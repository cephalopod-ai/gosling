use std::fs::{self, Permissions};
use std::io::{Cursor, Read, Write};
use std::path::Path;

use anyhow::Context;
use office_oxide::create::create_from_ir_to_writer;
use office_oxide::ir::{Element, InlineContent, TableCell};
use office_oxide::{Document, DocumentFormat, DocumentIR};
use rmcp::model::{CallToolResult, Content};
use schemars::JsonSchema;
use serde::Deserialize;

use super::edit::resolve_path;
use crate::config::base::link_target;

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
        let package = match build_package(&params.content, format) {
            Ok(package) => package,
            Err(cause) => return error(format!("Failed to write {}: {cause:#}", params.path)),
        };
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

fn build_package(markdown: &str, format: DocumentFormat) -> anyhow::Result<Vec<u8>> {
    let mut ir = DocumentIR::from_markdown(markdown, format);
    let text_cells = match format {
        DocumentFormat::Xlsx => TextCells::protect(&mut ir),
        _ => TextCells::default(),
    };
    let mut package = Cursor::new(Vec::new());
    create_from_ir_to_writer(&ir, format, &mut package)?;
    text_cells.restore(package.into_inner())
}

/// office_oxide 0.1.8 writes every table cell whose text parses as an `f64` as
/// a number, so `00123` loses its zeros, `9007199254740993` is rounded and
/// `NaN` becomes a number. Such cells that are not plain decimals go to the
/// writer as placeholders, which it keeps as text, and get their own text back
/// in the finished package.
#[derive(Default)]
struct TextCells {
    marker: String,
    originals: Vec<String>,
}

const PLACEHOLDER_END: char = '\u{E001}';

impl TextCells {
    fn protect(ir: &mut DocumentIR) -> Self {
        let mut protected = Self {
            marker: format!("\u{E000}{}:", uuid::Uuid::new_v4().simple()),
            originals: Vec::new(),
        };
        let tables = ir
            .sections
            .iter_mut()
            .flat_map(|section| section.elements.iter_mut())
            .filter_map(|element| match element {
                Element::Table(table) => Some(table),
                _ => None,
            });
        for cell in tables.flat_map(|table| table.rows.iter_mut().flat_map(|row| &mut row.cells)) {
            let text = cell_text(cell);
            if text.parse::<f64>().is_err() || is_plain_decimal(&text) {
                continue;
            }
            let mut placeholder = Some(format!(
                "{}{}{PLACEHOLDER_END}",
                protected.marker,
                protected.originals.len()
            ));
            for element in &mut cell.content {
                let Element::Paragraph(paragraph) = element else {
                    continue;
                };
                for inline in &mut paragraph.content {
                    if let InlineContent::Text(span) = inline {
                        span.text = placeholder.take().unwrap_or_default();
                    }
                }
            }
            protected.originals.push(text);
        }
        protected
    }

    fn restore(self, package: Vec<u8>) -> anyhow::Result<Vec<u8>> {
        if self.originals.is_empty() {
            return Ok(package);
        }
        let mut archive = zip::ZipArchive::new(Cursor::new(package))?;
        let mut restored = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for index in 0..archive.len() {
            let mut part = archive.by_index(index)?;
            let mut bytes = Vec::new();
            part.read_to_end(&mut bytes)?;
            let options =
                zip::write::SimpleFileOptions::default().compression_method(part.compression());
            restored.start_file(part.name(), options)?;
            if part.name().ends_with(".xml") {
                restored.write_all(self.replace(&String::from_utf8(bytes)?)?.as_bytes())?;
            } else {
                restored.write_all(&bytes)?;
            }
        }
        Ok(restored.finish()?.into_inner())
    }

    /// Text that parses as a number needs no XML escaping, so it replaces its
    /// placeholder verbatim.
    fn replace(&self, xml: &str) -> anyhow::Result<String> {
        let mut out = String::with_capacity(xml.len());
        let mut rest = xml;
        while let Some((before, after)) = rest.split_once(self.marker.as_str()) {
            out.push_str(before);
            let (index, tail) = after
                .split_once(PLACEHOLDER_END)
                .context("a text cell placeholder was cut short")?;
            let original = index
                .parse::<usize>()
                .ok()
                .and_then(|index| self.originals.get(index))
                .context("a text cell placeholder was not recognised")?;
            out.push_str(original);
            rest = tail;
        }
        out.push_str(rest);
        Ok(out)
    }
}

/// The text office_oxide judges a cell by.
fn cell_text(cell: &TableCell) -> String {
    cell.content
        .iter()
        .map(|element| match element {
            Element::Paragraph(paragraph) => paragraph
                .content
                .iter()
                .map(|inline| match inline {
                    InlineContent::Text(span) => span.text.as_str(),
                    InlineContent::LineBreak => "\n",
                    _ => "",
                })
                .collect(),
            _ => String::new(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// A quantity a spreadsheet holds exactly as written: digits with an optional
/// fraction, no leading zeros, no exponent, a minus sign only before a non-zero
/// value, and at most 15 significant digits, which an `f64` always gives back.
fn is_plain_decimal(text: &str) -> bool {
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    let (whole, fraction) = match unsigned.split_once('.') {
        Some((_, "")) => return false,
        Some(parts) => parts,
        None => (unsigned, ""),
    };
    let digits = || whole.chars().chain(fraction.chars());
    let significant = digits().skip_while(|digit| *digit == '0').count();
    !whole.is_empty()
        && digits().all(|digit| digit.is_ascii_digit())
        && (whole == "0" || !whole.starts_with('0'))
        && significant <= 15
        && (unsigned.len() == text.len() || significant > 0)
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
    let path = &link_target(path);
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

    fn first_sheet_xml(path: &Path) -> String {
        let mut archive = zip::ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
        let mut xml = String::new();
        archive
            .by_name("xl/worksheets/sheet1.xml")
            .unwrap()
            .read_to_string(&mut xml)
            .unwrap();
        xml
    }

    #[test]
    fn spreadsheet_identifiers_stay_text_and_plain_decimals_stay_numbers() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ids.xlsx");
        let identifiers = [
            "00123",
            "9007199254740993",
            "NaN",
            "inf",
            "1E3",
            "+5",
            "-0",
            ".5",
            "2026-12-26",
        ];
        let quantities = [
            ("42", "42"),
            ("-7", "-7"),
            ("12.50", "12.5"),
            ("0.25", "0.25"),
        ];
        let mut markdown = String::from("| Value |\n| --- |\n");
        for text in identifiers
            .iter()
            .chain(quantities.iter().map(|(text, _)| text))
        {
            markdown.push_str(&format!("| {text} |\n"));
        }

        assert_eq!(write(&path, &markdown).is_error, Some(false));

        let sheet = first_sheet_xml(&path);
        for text in identifiers {
            assert!(
                sheet.contains(&format!("<t>{text}</t>")),
                "{text} lost: {sheet}"
            );
        }
        for (_, stored) in quantities {
            assert!(
                sheet.contains(&format!("<v>{stored}</v>")),
                "{stored}: {sheet}"
            );
        }
        assert!(!sheet.contains('\u{E000}'));
        assert!(Document::open(&path)
            .unwrap()
            .plain_text()
            .contains("9007199254740993"));
    }

    #[test]
    fn plain_decimals_are_quantities_an_f64_keeps_exactly() {
        for text in ["0", "42", "-7", "0.25", "12.50", "123456789012345"] {
            assert!(is_plain_decimal(text), "{text}");
        }
        for text in [
            "00123",
            "-0",
            "-0.0",
            "+5",
            "1E3",
            "5.",
            ".5",
            "NaN",
            "inf",
            "1234567890123456",
        ] {
            assert!(!is_plain_decimal(text), "{text}");
        }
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

    #[cfg(unix)]
    #[test]
    fn replacement_through_a_link_updates_the_linked_document() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("report.docx");
        let link = temp.path().join("latest.docx");
        assert_eq!(write(&target, "# One\n\nFirst").is_error, Some(false));
        std::os::unix::fs::symlink("report.docx", &link).unwrap();

        assert_eq!(write(&link, "# Two\n\nSecond").is_error, Some(false));

        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert!(Document::open(&target)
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
