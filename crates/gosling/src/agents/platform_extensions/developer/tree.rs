use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use ignore::WalkBuilder;
use rmcp::model::{CallToolResult, Content};
use schemars::JsonSchema;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use super::edit::resolve_path;

const MAX_ENTRIES: usize = 4096;
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 16 * MAX_FILE_BYTES;
const MAX_DEPTH: usize = 64;

pub(super) fn cancelled() -> CallToolResult {
    CallToolResult::error(vec![Content::text("Tree traversal cancelled")])
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TreeParams {
    pub path: String,
    #[serde(default = "default_depth")]
    pub depth: u32,
}

fn default_depth() -> u32 {
    2
}

pub struct TreeTool;

impl TreeTool {
    pub fn new() -> Self {
        Self
    }

    pub fn tree(&self, params: TreeParams) -> CallToolResult {
        let root = PathBuf::from(&params.path);
        self.tree_at(root, params.depth, &CancellationToken::new())
    }

    pub(super) fn tree_with_cancellation(
        &self,
        params: TreeParams,
        working_dir: Option<&Path>,
        cancel: &CancellationToken,
    ) -> CallToolResult {
        let root = resolve_path(&params.path, working_dir);
        self.tree_at(root, params.depth, cancel)
    }

    fn tree_at(&self, root: PathBuf, depth: u32, cancel: &CancellationToken) -> CallToolResult {
        if cancel.is_cancelled() {
            return cancelled();
        }
        if !root.exists() {
            return CallToolResult::error(vec![Content::text(format!(
                "Path does not exist: {}",
                root.display()
            ))
            .with_priority(0.0)]);
        }

        if !root.is_dir() {
            return CallToolResult::error(vec![Content::text(format!(
                "Path is not a directory: {}",
                root.display()
            ))
            .with_priority(0.0)]);
        }

        let max_depth = if depth == 0 {
            usize::MAX
        } else {
            (depth as usize).saturating_add(1)
        };
        let (mut tree, truncated) =
            collect_tree(&root, max_depth, cancel, MAX_ENTRIES, MAX_TOTAL_BYTES);
        if cancel.is_cancelled() {
            return cancelled();
        }
        tree.compute_total_lines();

        let mut output = String::new();
        tree.render_into(0, &mut output);
        if truncated {
            output.push_str("Partial tree: entry, depth or byte limit reached. Counts exclude skipped files. Try a narrower path.");
        } else if output.is_empty() {
            output.push_str("(empty directory)");
        }

        CallToolResult::success(vec![Content::text(output).with_priority(0.0)])
    }
}

impl Default for TreeTool {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Default)]
struct DirectoryNode {
    dirs: BTreeMap<String, DirectoryNode>,
    files: BTreeMap<String, usize>,
    total_lines: usize,
}

impl DirectoryNode {
    fn insert_dir(&mut self, components: &[String]) {
        let mut node = self;
        for component in components {
            node = node.dirs.entry(component.clone()).or_default();
        }
    }

    fn insert_file(&mut self, components: &[String], line_count: usize) {
        if components.is_empty() {
            return;
        }

        let mut node = self;
        for component in &components[..components.len() - 1] {
            node = node.dirs.entry(component.clone()).or_default();
        }

        let filename = components[components.len() - 1].clone();
        node.files.insert(filename, line_count);
    }

    fn compute_total_lines(&mut self) -> usize {
        let dir_lines: usize = self
            .dirs
            .values_mut()
            .map(DirectoryNode::compute_total_lines)
            .sum();
        let file_lines: usize = self.files.values().copied().sum();
        self.total_lines = dir_lines + file_lines;
        self.total_lines
    }

    fn render_into(&self, depth: usize, out: &mut String) {
        let indent = "  ".repeat(depth);

        for (name, dir) in &self.dirs {
            out.push_str(&format!(
                "{}{}/  {}\n",
                indent,
                name,
                format_lines(dir.total_lines)
            ));
            dir.render_into(depth + 1, out);
        }

        for (name, line_count) in &self.files {
            out.push_str(&format!(
                "{}{}  {}\n",
                indent,
                name,
                format_lines(*line_count)
            ));
        }
    }
}

fn collect_tree(
    root: &Path,
    max_depth: usize,
    cancel: &CancellationToken,
    max_entries: usize,
    mut remaining_bytes: u64,
) -> (DirectoryNode, bool) {
    let mut builder = WalkBuilder::new(root);
    builder.git_ignore(true);
    builder.git_exclude(true);
    builder.git_global(true);
    builder.require_git(false);
    builder.ignore(true);
    builder.hidden(true);

    builder.max_depth(Some(max_depth.min(MAX_DEPTH)));
    let mut tree = DirectoryNode::default();
    let mut truncated = false;
    for (index, entry) in builder.build().enumerate() {
        if cancel.is_cancelled() || index > max_entries {
            truncated = true;
            break;
        }
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        if path == root {
            continue;
        }

        let rel = match path.strip_prefix(root) {
            Ok(rel) => rel,
            Err(_) => continue,
        };

        let components = match relative_components(rel) {
            Some(components) => components,
            None => continue,
        };

        if entry.file_type().is_some_and(|t| t.is_dir()) {
            truncated |= entry.depth() == MAX_DEPTH && max_depth > MAX_DEPTH;
            tree.insert_dir(&components);
        } else if entry.file_type().is_some_and(|t| t.is_file()) {
            match count_file_lines(path, &mut remaining_bytes) {
                Some(lines) => tree.insert_file(&components, lines),
                None => truncated = true,
            }
        }
    }

    (tree, truncated)
}

fn relative_components(path: &Path) -> Option<Vec<String>> {
    let mut components = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(value) => components.push(value.to_string_lossy().into_owned()),
            _ => return None,
        }
    }

    if components.is_empty() {
        None
    } else {
        Some(components)
    }
}

fn count_file_lines(path: &Path, remaining: &mut u64) -> Option<usize> {
    let limit = (*remaining).min(MAX_FILE_BYTES);
    let file = fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len > limit {
        return None;
    }
    let mut content = Vec::new();
    let read = file.take(limit).read_to_end(&mut content);
    *remaining -= content.len() as u64;
    read.ok()?;
    if content.len() as u64 != len {
        return None;
    }
    Some(std::str::from_utf8(&content).map_or(0, |text| text.lines().count()))
}

fn format_lines(lines: usize) -> String {
    if lines >= 1000 {
        format!("[{}K]", lines / 1000)
    } else {
        format!("[{}]", lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::model::RawContent;
    use tempfile::TempDir;

    fn extract_text(result: &CallToolResult) -> &str {
        match &result.content[0].raw {
            RawContent::Text(t) => &t.text,
            _ => panic!("expected text"),
        }
    }

    fn setup_tree() -> TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::create_dir_all(dir.path().join("tests")).unwrap();
        fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").unwrap();
        fs::write(dir.path().join("src/lib.rs"), "pub fn lib() {}\n").unwrap();
        fs::write(dir.path().join("tests/test.rs"), "#[test]\nfn t() {}\n").unwrap();
        dir
    }

    #[test]
    fn tree_expands_home_like_the_file_tools() {
        let missing = "gosling-tree-test-missing";
        let result = TreeTool::new().tree_with_cancellation(
            TreeParams {
                path: format!("~/{missing}"),
                depth: 1,
            },
            Some(Path::new("/unrelated/working/directory")),
            &CancellationToken::new(),
        );
        let expected = dirs::home_dir().unwrap().join(missing);
        assert_eq!(
            extract_text(&result),
            format!("Path does not exist: {}", expected.display())
        );
    }

    #[test]
    fn tree_reports_partial_results_for_large_or_excess_files() {
        let dir = setup_tree();
        let cancel = CancellationToken::new();
        let (_, truncated) = collect_tree(dir.path(), 2, &cancel, 1, MAX_TOTAL_BYTES);
        assert!(truncated);
        let (mut tree, truncated) = collect_tree(dir.path(), 2, &cancel, MAX_ENTRIES, 1);
        assert!(truncated);
        assert_eq!(tree.compute_total_lines(), 0);
        fs::File::create(dir.path().join("large.txt"))
            .unwrap()
            .set_len(MAX_FILE_BYTES + 1)
            .unwrap();
        let result = TreeTool::new().tree_at(dir.path().to_path_buf(), 0, &cancel);
        assert!(extract_text(&result).contains("Partial tree"));
        assert!(extract_text(&result).contains("src/  [2]"));
        cancel.cancel();
        let result = TreeTool::new().tree_at(dir.path().to_path_buf(), 0, &cancel);
        assert_eq!(result.is_error, Some(true));
        assert!(extract_text(&result).contains("cancelled"));
    }

    #[test]
    fn tree_lists_files_and_directories() {
        let dir = setup_tree();
        let tool = TreeTool::new();

        let result = tool.tree(TreeParams {
            path: dir.path().display().to_string(),
            depth: 2,
        });

        let text = extract_text(&result);
        assert!(text.contains("src/"));
        assert!(text.contains("tests/"));
        assert!(text.contains("main.rs"));
    }

    #[test]
    fn tree_respects_depth() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("a/b/c")).unwrap();
        fs::write(dir.path().join("a/b/c/deep.rs"), "fn deep() {}\n").unwrap();

        let tool = TreeTool::new();
        let result = tool.tree(TreeParams {
            path: dir.path().display().to_string(),
            depth: 1,
        });

        let text = extract_text(&result);
        assert!(text.contains("a/"));
        assert!(text.contains("b/"));
        assert!(!text.contains("deep.rs"));
    }

    #[test]
    fn tree_uses_gitignore() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(".gitignore"), "ignored/\n*.log\n").unwrap();
        fs::create_dir_all(dir.path().join("ignored")).unwrap();
        fs::write(dir.path().join("ignored/secret.rs"), "fn secret() {}\n").unwrap();
        fs::write(dir.path().join("visible.rs"), "fn visible() {}\n").unwrap();
        fs::write(dir.path().join("debug.log"), "hidden\n").unwrap();

        let tool = TreeTool::new();
        let result = tool.tree(TreeParams {
            path: dir.path().display().to_string(),
            depth: 2,
        });

        let text = extract_text(&result);
        assert!(text.contains("visible.rs"));
        assert!(!text.contains("ignored"));
        assert!(!text.contains("debug.log"));
    }
}
