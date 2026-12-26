use std::fs::{self, Permissions};
use std::io::{Cursor, Write};
use std::path::Path;

use anyhow::Context;
use office_oxide::create::create_from_markdown_to_writer;
use office_oxide::{Document, DocumentFormat};
use rmcp::model::{CallToolResult, Content};
use schemars::JsonSchema;
use serde::Deserialize;

use super::edit::resolve_path;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct DocumentWriteParams {
    /// Path of the document to create. Its extension selects the format: .docx, .xlsx, or .pptx.
    pub path: String,
    /// Markdown source. Headings, pipe tables, and lists are converted to the target format.
    pub content: String,
}

pub struct DocumentTool;

impl DocumentTool {
    pub fn new() -> Self {
        Self
    }

    pub fn write_document_with_cwd(
        &self,
        params: DocumentWriteParams,
        working_dir: Option<&Path>,
    ) -> CallToolResult {
        let path = resolve_path(&params.path, working_dir);

        let Some(format) = document_format(&path) else {
            return error(format!(
                "{} is not an Office document. write_document creates .docx, .xlsx, or .pptx; \
                 use write for text formats.",
                params.path
            ));
        };

        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                if let Err(cause) = fs::create_dir_all(parent) {
                    return error(format!(
                        "Failed to create directory {}: {cause}",
                        parent.display()
                    ));
                }
            }
        }

        let existing = fs::metadata(&path).ok();
        let mut package = Cursor::new(Vec::new());
        if let Err(cause) = create_from_markdown_to_writer(&params.content, format, &mut package) {
            return error(format!("Failed to write {}: {cause}", params.path));
        }
        let package = package.into_inner();
        let permissions = existing.as_ref().map(fs::Metadata::permissions);
        if let Err(cause) = replace_document(&path, format, &package, permissions) {
            return error(format!("Failed to write {}: {cause:#}", params.path));
        }

        let action = if existing.is_some() {
            "Replaced"
        } else {
            "Created"
        };
        CallToolResult::success(vec![Content::text(format!(
            "{action} {} ({} bytes)",
            params.path,
            package.len()
        ))
        .with_priority(0.0)])
    }
}

/// Stages the package beside `path` and renames it into place only after it
/// reads back, so a failed write leaves any previous document untouched.
/// `permissions` are the replaced document's; a new one gets the usual
/// permissions for a newly created file.
fn replace_document(
    path: &Path,
    format: DocumentFormat,
    package: &[u8],
    permissions: Option<Permissions>,
) -> anyhow::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut builder = tempfile::Builder::new();
    builder.prefix(".gosling-document-").suffix(".tmp");
    #[cfg(unix)]
    if permissions.is_none() {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(Permissions::from_mode(0o666));
    }
    let mut staged = builder.tempfile_in(parent)?;
    staged.write_all(package)?;
    staged.as_file().sync_all()?;
    Document::from_reader(staged.reopen()?, format)
        .context("the new document could not be read back")?;
    if let Some(permissions) = permissions {
        fs::set_permissions(staged.path(), permissions)?;
    }
    staged.persist(path).map_err(|e| e.error)?;
    Ok(())
}

impl Default for DocumentTool {
    fn default() -> Self {
        Self::new()
    }
}

/// office_oxide reads the legacy formats but can only create OOXML, so the
/// tool advertises exactly the three it can write.
fn document_format(path: &Path) -> Option<DocumentFormat> {
    match path
        .extension()
        .and_then(|value| value.to_str())?
        .to_ascii_lowercase()
        .as_str()
    {
        "docx" => Some(DocumentFormat::Docx),
        "xlsx" => Some(DocumentFormat::Xlsx),
        "pptx" => Some(DocumentFormat::Pptx),
        _ => None,
    }
}

fn error(message: String) -> CallToolResult {
    CallToolResult::error(vec![Content::text(message).with_priority(0.0)])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn write(path: &Path, content: &str) -> CallToolResult {
        DocumentTool::new().write_document_with_cwd(
            DocumentWriteParams {
                path: path.to_string_lossy().into_owned(),
                content: content.to_string(),
            },
            None,
        )
    }

    fn text_of(result: &CallToolResult) -> String {
        match &result.content[0].raw {
            rmcp::model::RawContent::Text(text) => text.text.clone(),
            _ => panic!("expected text content"),
        }
    }

    #[test]
    fn writes_a_readable_docx_from_markdown() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("report.docx");

        let result = write(&path, "# Findings\n\nThe sample held.\n");

        assert_eq!(result.is_error, Some(false));
        assert!(text_of(&result).starts_with("Created"));
        let document = Document::open(&path).unwrap();
        assert_eq!(document.format(), DocumentFormat::Docx);
        assert!(document.plain_text().contains("The sample held."));
    }

    #[test]
    fn writes_a_spreadsheet_from_a_markdown_table() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("costs.xlsx");

        let result = write(
            &path,
            "# Costs\n\n| Item | Amount |\n| --- | --- |\n| Launch | 42 |\n",
        );

        assert_eq!(result.is_error, Some(false));
        let document = Document::open(&path).unwrap();
        assert_eq!(document.format(), DocumentFormat::Xlsx);
        let text = document.plain_text();
        assert!(text.contains("Launch"));
        assert!(text.contains("42"));
    }

    #[test]
    fn creates_missing_parent_directories_and_reports_replacement() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("deliverables").join("deck.pptx");

        assert_eq!(write(&path, "# One\n\nFirst").is_error, Some(false));
        let replaced = write(&path, "# Two\n\nSecond");

        assert_eq!(replaced.is_error, Some(false));
        assert!(text_of(&replaced).starts_with("Replaced"));
        assert!(Document::open(&path)
            .unwrap()
            .plain_text()
            .contains("Second"));
        assert_eq!(entries(path.parent().unwrap()), ["deck.pptx"]);
    }

    #[test]
    fn a_package_that_does_not_read_back_never_replaces_the_document() {
        for (name, format) in [
            ("report.docx", DocumentFormat::Docx),
            ("costs.xlsx", DocumentFormat::Xlsx),
            ("deck.pptx", DocumentFormat::Pptx),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let path = temp.path().join(name);
            assert_eq!(write(&path, "# Original\n\nKeep me").is_error, Some(false));
            let original = fs::read(&path).unwrap();

            let error =
                replace_document(&path, format, b"not an office package", None).unwrap_err();

            assert!(format!("{error:#}").contains("could not be read back"));
            assert_eq!(fs::read(&path).unwrap(), original, "{name} changed");
            assert_eq!(
                entries(temp.path()),
                [name],
                "a staged file was left beside {name}"
            );
        }
    }

    #[test]
    fn a_failed_rename_leaves_no_staged_file() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("report.docx");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("inside.txt"), "kept").unwrap();

        let result = write(&path, "# Report");

        assert_eq!(result.is_error, Some(true));
        assert_eq!(fs::read_to_string(path.join("inside.txt")).unwrap(), "kept");
        assert_eq!(entries(temp.path()), ["report.docx"]);
    }

    #[cfg(unix)]
    #[test]
    fn replacement_keeps_permissions_and_new_documents_get_the_usual_ones() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let temp = tempfile::tempdir().unwrap();
        let reference = temp.path().join("reference");
        fs::File::create(&reference).unwrap();

        let path = temp.path().join("report.docx");
        assert_eq!(write(&path, "# One\n\nFirst").is_error, Some(false));
        assert_eq!(mode(&path), mode(&reference));

        fs::set_permissions(&path, Permissions::from_mode(0o600)).unwrap();
        assert_eq!(write(&path, "# Two\n\nSecond").is_error, Some(false));
        assert_eq!(mode(&path), 0o600);
        assert!(Document::open(&path)
            .unwrap()
            .plain_text()
            .contains("Second"));
    }

    #[test]
    fn rejects_formats_it_cannot_create() {
        let temp = tempfile::tempdir().unwrap();

        for name in ["notes.odt", "legacy.doc", "notes.md", "plain"] {
            let result = write(&temp.path().join(name), "# Heading");
            assert_eq!(result.is_error, Some(true), "{name} should be rejected");
            assert!(text_of(&result).contains(".docx, .xlsx, or .pptx"));
        }
    }
}
