//! Pure local preview of explicitly selected UTF-8 text materials. This does
//! not open files, scan directories, register sources or authorize sending
//! anything to a provider. The trusted host supplies a document identity and
//! immutable snapshot revision (allocate a new revision whenever bytes change).
use crate::policy::{Sensitivity, SourceVersion};
use ring::digest::{self, SHA256};
use std::fmt;

/// Domain-separated length framing; hash is integrity, not permission.
pub(crate) struct Fingerprint(digest::Context);
impl Fingerprint {
    pub(crate) fn new(domain: &[u8]) -> Self {
        let mut hash = Self(digest::Context::new(&SHA256));
        hash.field(domain);
        hash
    }
    pub(crate) fn field(&mut self, bytes: &[u8]) {
        self.0.update(&(bytes.len() as u64).to_be_bytes());
        self.0.update(bytes);
    }
    pub(crate) fn text(&mut self, text: &str) {
        self.field(text.as_bytes());
    }
    pub(crate) fn key(&mut self, key: &SourceVersion) {
        self.text(&key.id);
        self.text(&key.version);
    }
    pub(crate) fn finish(self) -> [u8; 32] {
        self.0
            .finish()
            .as_ref()
            .try_into()
            .expect("SHA-256 is 32 bytes")
    }
}
pub const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_TEXT_UTF16_UNITS: usize = 500_000;
pub const MAX_RECORDS: usize = 2_500;
pub const MAX_PHYSICAL_LINES: usize = 8_000;
pub const MAX_LINE_BYTES: usize = 12_000;
pub const MAX_RECORD_BYTES: usize = 48_000;
pub const MAX_COLUMNS: usize = 256;
pub const MAX_FIELD_BYTES: usize = 12_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MaterialFormat {
    Text,
    Markdown,
    Csv,
}

/// All metadata and the selection must originate in the trusted host, not a
/// model. File identity is an opaque stable ID, not a file name or absolute path.
/// Revision is a host-issued immutable version, not a digest computed here.
pub struct MaterialInput<'a> {
    pub project_id: &'a str,
    pub goal_id: &'a str,
    pub file_id: &'a str,
    pub revision: &'a str,
    pub filename: &'a str,
    pub sensitivity: Sensitivity,
    pub bytes: &'a [u8],
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Locator {
    /// 1-based logical record number, including blank records.
    pub record: usize,
    /// Inclusive 1-based physical source line range.
    pub start_line: usize,
    pub end_line: usize,
    /// Half-open byte range in the supplied document, excluding the record
    /// delimiter, but retaining internal CSV line endings and quote bytes.
    pub start_byte: usize,
    pub end_byte: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LineEnding {
    None,
    Lf,
    CrLf,
    Cr,
}
impl LineEnding {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "",
            Self::Lf => "\n",
            Self::CrLf => "\r\n",
            Self::Cr => "\r",
        }
    }
}

/// Preview material is not a grant or an execution payload. Keep it local;
/// explicitly select bounded source versions for the context catalogue.
#[derive(Clone, Eq, PartialEq)]
pub struct MaterialRecord {
    source_id: String,
    revision: String,
    locator: Locator,
    /// Literal raw text, including quotes and any formula-looking CSV cells.
    raw: String,
    ending: LineEnding,
    /// Decoded CSV fields, with quotes removed and escaped quotes unescaped.
    /// Nothing is evaluated or normalized; None for text/Markdown.
    fields: Option<Vec<String>>,
}
impl MaterialRecord {
    pub fn raw(&self) -> &str {
        &self.raw
    }
    pub fn locator(&self) -> &Locator {
        &self.locator
    }
    pub fn ending(&self) -> LineEnding {
        self.ending
    }
    pub fn fields(&self) -> Option<&[String]> {
        self.fields.as_deref()
    }
    pub fn source_version(&self) -> SourceVersion {
        SourceVersion {
            id: self.source_id.clone(),
            version: self.revision.clone(),
        }
    }
    pub fn place(&self) -> String {
        if self.locator.start_line == self.locator.end_line {
            format!("第 {} 行", self.locator.start_line)
        } else {
            format!(
                "第 {}–{} 行",
                self.locator.start_line, self.locator.end_line
            )
        }
    }
}
impl fmt::Debug for MaterialRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MaterialRecord")
            .field("locator", &self.locator)
            .field("ending", &self.ending)
            .field("bytes", &self.raw.len())
            .field("columns", &self.fields.as_ref().map(Vec::len))
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Eq, PartialEq)]
pub struct MaterialPreview {
    project_id: String,
    goal_id: String,
    file_id: String,
    namespace: String,
    document_sha256: [u8; 32],
    revision: String,
    filename: String,
    format: MaterialFormat,
    sensitivity: Sensitivity,
    utf8_bom: bool,
    records: Vec<MaterialRecord>,
}
impl MaterialPreview {
    pub fn project_id(&self) -> &str {
        &self.project_id
    }
    pub fn goal_id(&self) -> &str {
        &self.goal_id
    }
    pub fn file_id(&self) -> &str {
        &self.file_id
    }
    pub fn revision(&self) -> &str {
        &self.revision
    }
    pub fn filename(&self) -> &str {
        &self.filename
    }
    pub fn format(&self) -> MaterialFormat {
        self.format
    }
    pub fn sensitivity(&self) -> Sensitivity {
        self.sensitivity
    }
    pub fn utf8_bom(&self) -> bool {
        self.utf8_bom
    }
    pub fn records(&self) -> &[MaterialRecord] {
        &self.records
    }
    /// Full document including BOM and delimiters; not permission to send it.
    pub fn document_sha256(&self) -> &[u8; 32] {
        &self.document_sha256
    }
}
impl fmt::Debug for MaterialPreview {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MaterialPreview")
            .field("format", &self.format)
            .field("record_count", &self.records.len())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LimitKind {
    FileBytes,
    TextUnits,
    PhysicalLines,
    LineBytes,
    Records,
    RecordBytes,
    Columns,
    FieldBytes,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MaterialError {
    InvalidIdentity,
    InvalidFilename,
    UnsupportedFormat,
    InvalidUtf8,
    ContainsNul,
    EmptyFile,
    MalformedCsv { record: usize, line: usize },
    Limit(LimitKind),
}
impl fmt::Display for MaterialError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never put supplied names, source text or cells into diagnostics.
        write!(f, "{self:?}")
    }
}
impl std::error::Error for MaterialError {}
type Result<T> = std::result::Result<T, MaterialError>;

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b':'))
        && id.bytes().any(|b| b.is_ascii_alphanumeric())
}
fn format_for(filename: &str) -> Result<MaterialFormat> {
    // A plain basename only: reject both Windows and Unix path syntax.
    if filename.is_empty()
        || filename.len() > 255
        || filename.trim() != filename
        || filename.chars().any(|ch| {
            ch.is_control() || matches!(ch, '/' | '\\' | ':' | '<' | '>' | '|' | '?' | '*' | '"')
        })
    {
        return Err(MaterialError::InvalidFilename);
    }
    let (stem, ext) = filename
        .rsplit_once('.')
        .ok_or(MaterialError::UnsupportedFormat)?;
    if stem.trim().is_empty() || stem.ends_with('.') || stem.ends_with(' ') {
        return Err(MaterialError::InvalidFilename);
    }
    let first_part = stem
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    if matches!(first_part.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (first_part.len() == 4
            && (first_part.starts_with("COM") || first_part.starts_with("LPT"))
            && matches!(first_part.as_bytes()[3], b'1'..=b'9'))
    {
        return Err(MaterialError::InvalidFilename);
    }
    match ext.to_ascii_lowercase().as_str() {
        "txt" => Ok(MaterialFormat::Text),
        "md" | "markdown" => Ok(MaterialFormat::Markdown),
        "csv" => Ok(MaterialFormat::Csv),
        _ => Err(MaterialError::UnsupportedFormat),
    }
}
fn ending_at(bytes: &[u8], i: usize) -> Option<(LineEnding, usize)> {
    match bytes.get(i) {
        Some(b'\n') => Some((LineEnding::Lf, 1)),
        Some(b'\r') if bytes.get(i + 1) == Some(&b'\n') => Some((LineEnding::CrLf, 2)),
        Some(b'\r') => Some((LineEnding::Cr, 1)),
        _ => None,
    }
}

pub fn parse(input: MaterialInput<'_>) -> Result<MaterialPreview> {
    if ![
        input.project_id,
        input.goal_id,
        input.file_id,
        input.revision,
    ]
    .into_iter()
    .all(valid_id)
    {
        return Err(MaterialError::InvalidIdentity);
    }
    let format = format_for(input.filename)?;
    if input.bytes.len() > MAX_FILE_BYTES {
        return Err(MaterialError::Limit(LimitKind::FileBytes));
    }
    let text = std::str::from_utf8(input.bytes).map_err(|_| MaterialError::InvalidUtf8)?;
    if input.bytes.contains(&0) {
        return Err(MaterialError::ContainsNul);
    }
    let bom = text.starts_with('\u{feff}');
    let offset = if bom { 3 } else { 0 };
    if text.len() == offset {
        return Err(MaterialError::EmptyFile);
    }
    if text[offset..].encode_utf16().count() > MAX_TEXT_UTF16_UNITS {
        return Err(MaterialError::Limit(LimitKind::TextUnits));
    }

    // Bound *physical* input lines independently of record count, so a single
    // excessively long or highly multiline quoted CSV record cannot evade limits.
    let mut start = offset;
    let mut i = offset;
    let mut lines = 0;
    while i < input.bytes.len() {
        if let Some((_, n)) = ending_at(input.bytes, i) {
            lines += 1;
            if i - start > MAX_LINE_BYTES {
                return Err(MaterialError::Limit(LimitKind::LineBytes));
            }
            i += n;
            start = i;
        } else {
            i += 1;
        }
    }
    if start < i {
        lines += 1;
        if i - start > MAX_LINE_BYTES {
            return Err(MaterialError::Limit(LimitKind::LineBytes));
        }
    }
    if lines > MAX_PHYSICAL_LINES {
        return Err(MaterialError::Limit(LimitKind::PhysicalLines));
    }
    // Scope logical IDs to project/goal/file; length framing removes delimiter ambiguity.
    let mut namespace = Fingerprint::new(b"awb/material-file/v1");
    for part in [input.project_id, input.goal_id, input.file_id] {
        namespace.text(part);
    }
    use std::fmt::Write;
    let mut namespace_hex = String::with_capacity(64);
    for byte in namespace.finish() {
        write!(namespace_hex, "{byte:02x}").expect("String write");
    }
    let mut preview = MaterialPreview {
        project_id: input.project_id.into(),
        goal_id: input.goal_id.into(),
        file_id: input.file_id.into(),
        namespace: namespace_hex,
        document_sha256: digest::digest(&SHA256, input.bytes)
            .as_ref()
            .try_into()
            .expect("SHA-256 is 32 bytes"),
        revision: input.revision.into(),
        filename: input.filename.into(),
        format,
        sensitivity: input.sensitivity,
        utf8_bom: bom,
        records: Vec::new(),
    };
    match format {
        MaterialFormat::Csv => csv(text, offset, &mut preview)?,
        _ => lines_preview(text, offset, &mut preview)?,
    }
    Ok(preview)
}

fn push_record(
    preview: &mut MaterialPreview,
    text: &str,
    locator: Locator,
    ending: LineEnding,
    fields: Option<Vec<String>>,
) -> Result<()> {
    if preview.records.len() >= MAX_RECORDS {
        return Err(MaterialError::Limit(LimitKind::Records));
    }
    if locator.end_byte - locator.start_byte > MAX_RECORD_BYTES {
        return Err(MaterialError::Limit(LimitKind::RecordBytes));
    }
    let label = if preview.format == MaterialFormat::Csv {
        "row"
    } else {
        "line"
    };
    let source_id = format!(
        "material:v1:{}:{}:{}",
        preview.namespace, label, locator.record
    );
    preview.records.push(MaterialRecord {
        source_id,
        revision: preview.revision.clone(),
        raw: text[locator.start_byte..locator.end_byte].into(),
        locator,
        ending,
        fields,
    });
    Ok(())
}

fn lines_preview(text: &str, mut start: usize, preview: &mut MaterialPreview) -> Result<()> {
    let mut i = start;
    let mut line = 1;
    while i < text.len() {
        if let Some((ending, n)) = ending_at(text.as_bytes(), i) {
            push_record(
                preview,
                text,
                Locator {
                    record: line,
                    start_line: line,
                    end_line: line,
                    start_byte: start,
                    end_byte: i,
                },
                ending,
                None,
            )?;
            i += n;
            start = i;
            line += 1;
        } else {
            i += 1;
        }
    }
    if start < i {
        push_record(
            preview,
            text,
            Locator {
                record: line,
                start_line: line,
                end_line: line,
                start_byte: start,
                end_byte: i,
            },
            LineEnding::None,
            None,
        )?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CsvState {
    Start,
    Unquoted,
    Quoted,
    Closed,
}

fn add_field(fields: &mut Vec<String>, field: &mut Vec<u8>) -> Result<()> {
    if fields.len() >= MAX_COLUMNS {
        return Err(MaterialError::Limit(LimitKind::Columns));
    }
    fields.push(String::from_utf8(std::mem::take(field)).map_err(|_| MaterialError::InvalidUtf8)?);
    Ok(())
}
fn append_field(field: &mut Vec<u8>, data: &[u8]) -> Result<()> {
    if field.len() + data.len() > MAX_FIELD_BYTES {
        return Err(MaterialError::Limit(LimitKind::FieldBytes));
    }
    field.extend_from_slice(data);
    Ok(())
}

/// Strict CSV grammar: comma delimiter; quotes only at field start; a doubled
/// quote inside a quoted field escapes it. Embedded line endings stay literal.
/// Blank lines and trailing empty cells are deliberately retained.
fn csv(text: &str, mut start: usize, preview: &mut MaterialPreview) -> Result<()> {
    let bytes = text.as_bytes();
    let mut state = CsvState::Start;
    let mut fields = Vec::new();
    let mut field = Vec::new();
    let mut i = start;
    let mut line = 1;
    let mut first_line = 1;
    while i < bytes.len() {
        let record = preview.records.len() + 1;
        if i - start > MAX_RECORD_BYTES {
            return Err(MaterialError::Limit(LimitKind::RecordBytes));
        }
        if let Some((ending, len)) = ending_at(bytes, i) {
            if state == CsvState::Quoted {
                append_field(&mut field, &bytes[i..i + len])?;
            } else {
                add_field(&mut fields, &mut field)?;
                push_record(
                    preview,
                    text,
                    Locator {
                        record,
                        start_line: first_line,
                        end_line: line,
                        start_byte: start,
                        end_byte: i,
                    },
                    ending,
                    Some(std::mem::take(&mut fields)),
                )?;
                state = CsvState::Start;
                start = i + len;
                first_line = line + 1;
            }
            line += 1;
            i += len;
            continue;
        }

        let b = bytes[i];
        match state {
            CsvState::Start | CsvState::Unquoted => {
                if b == b',' {
                    add_field(&mut fields, &mut field)?;
                    state = CsvState::Start;
                } else if b == b'"' {
                    if state != CsvState::Start {
                        return Err(MaterialError::MalformedCsv { record, line });
                    }
                    state = CsvState::Quoted;
                } else {
                    append_field(&mut field, &bytes[i..i + 1])?;
                    state = CsvState::Unquoted;
                }
            }
            CsvState::Quoted => {
                if b == b'"' {
                    if bytes.get(i + 1) == Some(&b'"') {
                        append_field(&mut field, b"\"")?;
                        i += 1;
                    } else {
                        state = CsvState::Closed;
                    }
                } else {
                    append_field(&mut field, &bytes[i..i + 1])?;
                }
            }
            CsvState::Closed => {
                if b != b',' {
                    return Err(MaterialError::MalformedCsv { record, line });
                }
                add_field(&mut fields, &mut field)?;
                state = CsvState::Start;
            }
        }
        i += 1;
    }
    let record = preview.records.len() + 1;
    if state == CsvState::Quoted {
        return Err(MaterialError::MalformedCsv { record, line });
    }
    if start < i {
        add_field(&mut fields, &mut field)?;
        push_record(
            preview,
            text,
            Locator {
                record,
                start_line: first_line,
                end_line: line,
                start_byte: start,
                end_byte: i,
            },
            LineEnding::None,
            Some(fields),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn input<'a>(filename: &'a str, bytes: &'a [u8]) -> MaterialInput<'a> {
        MaterialInput {
            project_id: "p1",
            goal_id: "g1",
            file_id: "doc42",
            revision: "v1",
            filename,
            sensitivity: Sensitivity::ProjectPrivate,
            bytes,
        }
    }
    fn lossless(p: &MaterialPreview, bytes: &[u8]) {
        let mut actual = Vec::new();
        if p.utf8_bom {
            actual.extend_from_slice(&[0xef, 0xbb, 0xbf]);
        }
        for r in &p.records {
            assert_eq!(r.locator.start_byte, actual.len());
            actual.extend_from_slice(r.raw.as_bytes());
            assert_eq!(r.locator.end_byte, actual.len());
            actual.extend_from_slice(r.ending.as_str().as_bytes());
        }
        assert_eq!(actual, bytes);
    }
    #[test]
    fn text_and_md_bom_unicode_blank_lines_preserve_offsets() {
        let bytes = "\u{feff}你好😀\r\n\r\n  **正文**  \n末行".as_bytes();
        let p = parse(input("笔记.MD", bytes)).unwrap();
        assert_eq!(p.format, MaterialFormat::Markdown);
        assert_eq!(p.records.len(), 4);
        assert_eq!(p.records[1].raw, "");
        assert_eq!(p.records[2].raw, "  **正文**  ");
        assert_eq!(p.records[0].locator.start_byte, 3);
        assert_eq!(p.records[0].locator.end_line, 1);
        assert_eq!(p.records[3].ending, LineEnding::None);
        assert!(p.records.iter().all(|r| r.fields.is_none()));
        lossless(&p, bytes);
        assert_eq!(
            parse(input("plain.txt", b"a\rb\n")).unwrap().records.len(),
            2
        );
    }
    #[test]
    fn csv_preserves_multiline_escaped_quotes_commas_empty_cells_and_formula() {
        let bytes =
            "\u{feff}姓名,内容,公式\r\n白,\"有,逗号\r\n还有\"\"引号\"\"😀\",=1+2\r\n,\n末行,,\"+\""
                .as_bytes();
        let p = parse(input("表.CsV", bytes)).unwrap();
        assert_eq!(p.records.len(), 4);
        let row = &p.records[1];
        assert_eq!(
            row.fields.as_ref().unwrap(),
            &["白", "有,逗号\r\n还有\"引号\"😀", "=1+2"]
        );
        assert_eq!(
            (
                row.locator.record,
                row.locator.start_line,
                row.locator.end_line
            ),
            (2, 2, 3)
        );
        assert_eq!(p.records[2].fields.as_ref().unwrap(), &["", ""]);
        assert_eq!(p.records[3].fields.as_ref().unwrap(), &["末行", "", "+"]);
        assert_eq!(p.records[3].locator.start_line, 5);
        lossless(&p, bytes);
    }
    #[test]
    fn no_formula_execution_or_transformation() {
        let bytes = b"=SUM(A1:A9),+1,-1,@foo,\t=foo, \"";
        assert!(matches!(
            parse(input("evil.csv", bytes)),
            Err(MaterialError::MalformedCsv { .. })
        ));
        let bytes = b"=SUM(A1:A9),+1,-1,@foo,\t=foo,\"=HYPERLINK(\"\"url\"\")\"";
        let p = parse(input("evil.csv", bytes)).unwrap();
        assert_eq!(
            p.records[0].fields.as_ref().unwrap(),
            &[
                "=SUM(A1:A9)",
                "+1",
                "-1",
                "@foo",
                "\t=foo",
                "=HYPERLINK(\"url\")"
            ]
        );
        lossless(&p, bytes);
    }
    #[test]
    fn stable_scoped_id_and_revision() {
        let p = parse(input("foo.txt", b"a\nb")).unwrap();
        let q = parse(input("foo.txt", b"a\nb")).unwrap();
        assert_eq!(p, q);
        assert_eq!(p.project_id, "p1");
        assert_eq!(p.goal_id, "g1");
        assert_eq!(p.sensitivity, Sensitivity::ProjectPrivate);
        assert_ne!(p.records[0].source_id, p.records[1].source_id);
        let mut inp = input("renamed.txt", b"a\nc");
        inp.revision = "v2";
        let q = parse(inp).unwrap();
        assert_eq!(p.records[0].source_id, q.records[0].source_id);
        assert_ne!(p.records[0].source_version(), q.records[0].source_version());
        assert!(!format!("{p:?}").contains("foo.txt"));
        assert!(!format!("{:?}", p.records[0]).contains("doc42"));
    }
    #[test]
    fn exact_scope_is_framed_and_bounded_even_with_ambiguous_punctuation() {
        fn version(project: &str, goal: &str, file: &str) -> SourceVersion {
            let mut job = input("same.txt", b"identical bytes");
            job.project_id = project;
            job.goal_id = goal;
            job.file_id = file;
            parse(job).unwrap().records()[0].source_version()
        }
        let key = version("project", "goal", "file");
        assert_ne!(key, version("other", "goal", "file"));
        assert_ne!(key, version("project", "other", "file"));
        assert_ne!(version("a:b", "c", "d"), version("a", "b:c", "d"));
        assert_ne!(version("a", "b:c", "d"), version("a", "b", "c:d"));
        let max = "x".repeat(128);
        assert!(version(&max, &max, &max).id.len() <= 100);
    }
    #[test]
    fn strict_errors_reject_invalid_input_without_partial_records() {
        assert_eq!(
            parse(input("../secret.txt", b"a")),
            Err(MaterialError::InvalidFilename)
        );
        assert_eq!(
            parse(input("C:\\secret.txt", b"a")),
            Err(MaterialError::InvalidFilename)
        );
        assert_eq!(
            parse(input("CON.csv", b"a")),
            Err(MaterialError::InvalidFilename)
        );
        assert_eq!(
            parse(input("script.exe", b"a")),
            Err(MaterialError::UnsupportedFormat)
        );
        assert_eq!(
            parse(input("text.txt", &[0xff])),
            Err(MaterialError::InvalidUtf8)
        );
        assert_eq!(
            parse(input("text.txt", b"a\0b")),
            Err(MaterialError::ContainsNul)
        );
        assert_eq!(parse(input("text.txt", b"")), Err(MaterialError::EmptyFile));
        let mut bad = input("good.txt", b"a");
        bad.file_id = "../path";
        assert_eq!(parse(bad), Err(MaterialError::InvalidIdentity));
        for bytes in [b"ok\n\"unclosed".as_slice(), b"a\"b", b"\"a\"x", b" \"a\""] {
            assert!(matches!(
                parse(input("text.csv", bytes)),
                Err(MaterialError::MalformedCsv { .. })
            ));
        }
    }
    #[test]
    fn every_budget_is_enforced() {
        let bytes = vec![b'a'; MAX_FILE_BYTES + 1];
        assert_eq!(
            parse(input("a.txt", &bytes)),
            Err(MaterialError::Limit(LimitKind::FileBytes))
        );
        let bytes = "a\n".repeat(MAX_TEXT_UTF16_UNITS / 2 + 1);
        assert_eq!(
            parse(input("a.txt", bytes.as_bytes())),
            Err(MaterialError::Limit(LimitKind::TextUnits))
        );
        let bytes = "\n".repeat(MAX_PHYSICAL_LINES + 1);
        assert_eq!(
            parse(input("a.csv", bytes.as_bytes())),
            Err(MaterialError::Limit(LimitKind::PhysicalLines))
        );
        let bytes = vec![b'a'; MAX_LINE_BYTES + 1];
        assert_eq!(
            parse(input("a.txt", &bytes)),
            Err(MaterialError::Limit(LimitKind::LineBytes))
        );
        let bytes = "x\n".repeat(MAX_RECORDS + 1);
        assert_eq!(
            parse(input("a.txt", bytes.as_bytes())),
            Err(MaterialError::Limit(LimitKind::Records))
        );
        let bytes = ",".repeat(MAX_COLUMNS);
        assert_eq!(
            parse(input("a.csv", bytes.as_bytes())),
            Err(MaterialError::Limit(LimitKind::Columns))
        );
        let bytes = format!(
            "\"{}\n{}\"",
            "x".repeat(MAX_FIELD_BYTES / 2),
            "x".repeat(MAX_FIELD_BYTES / 2)
        );
        assert_eq!(
            parse(input("a.csv", bytes.as_bytes())),
            Err(MaterialError::Limit(LimitKind::FieldBytes))
        );
        // One big record over several physical lines; fields are individually within bound.
        let mut bytes = String::from("\"");
        for _ in 0..10 {
            bytes.push_str(&"x".repeat(MAX_RECORD_BYTES / 10));
            bytes.push_str("\n\",\"");
        }
        bytes.push('"');
        assert_eq!(
            parse(input("a.csv", bytes.as_bytes())),
            Err(MaterialError::Limit(LimitKind::RecordBytes))
        );
    }
}
