//! Office Open XML (`.docx`, `.pptx`, `.xlsx`) and OpenDocument (`.odt`, `.odp`, `.ods`) read straight from their zip,
//! for a computer without LibreOffice. What comes out is the content, not the page: headings, paragraphs, lists, tables
//! and pictures in their order. Layout, fonts, colours, charts, drawings, formulas without a stored value, headers,
//! footers and notes are not shown; numbers are shown as stored (dates are recognised, other number formats are not).
//!
//! The zip and its XML are untrusted: entries are counted and each is read up to a limit whatever its header claims,
//! all of them together too, and `roxmltree` refuses a document type, so there are no entities to expand or fetch.

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use base64::Engine as _;
use roxmltree::{Document, Node};
use zip::ZipArchive;

use super::section;
use crate::model::{DocumentBlock, DocumentSection, DocumentView};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Word,
    Slides,
    Sheets,
    Open,
}

const MOST_ENTRIES: usize = 5000;
const MOST_XML: u64 = 12 << 20;
const MOST_PICTURE: u64 = 6 << 20;
const MOST_UNPACKED: u64 = 64 << 20;
/// The most of pictures and of text one file is sent with.
const MOST_PICTURES_SENT: usize = 12 << 20;
const MOST_TEXT: usize = 1 << 20;
const MOST_BLOCKS: usize = 4000;
const MOST_SECTIONS: usize = 200;
const MOST_ROWS: usize = 500;
const MOST_COLUMNS: usize = 40;

const BROKEN: &str = "This file could not be opened.";

struct Package {
    zip: ZipArchive<File>,
    unpacked: u64,
    pictures: usize,
    text: usize,
    blocks: usize,
    /// Whether anything was left out for a limit.
    cut: bool,
}

impl Package {
    fn open(path: &Path) -> Result<Self, String> {
        let zip = ZipArchive::new(File::open(path).map_err(|_| BROKEN)?).map_err(|_| BROKEN)?;
        if zip.len() > MOST_ENTRIES {
            return Err("This file has too many parts to show here.".to_owned());
        }
        Ok(Self { zip, unpacked: 0, pictures: 0, text: 0, blocks: 0, cut: false })
    }

    fn bytes(&mut self, name: &str, most: u64) -> Option<Vec<u8>> {
        let most = most.min(MOST_UNPACKED - self.unpacked);
        let entry = self.zip.by_name(name).ok()?;
        let mut out = Vec::new();
        entry.take(most + 1).read_to_end(&mut out).ok()?;
        if out.len() as u64 > most {
            self.cut = true;
            return None;
        }
        self.unpacked += out.len() as u64;
        Some(out)
    }

    fn xml(&mut self, name: &str) -> Option<String> {
        String::from_utf8(self.bytes(name, MOST_XML)?).ok()
    }

    fn picture(&mut self, name: &str) -> Option<DocumentBlock> {
        let media = match name.rsplit('.').next()?.to_ascii_lowercase().as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "bmp" => "image/bmp",
            "webp" => "image/webp",
            _ => return None,
        };
        let bytes = self.bytes(name, MOST_PICTURE)?;
        let url = format!("data:{media};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes));
        if self.pictures + url.len() > MOST_PICTURES_SENT {
            self.cut = true;
            return None;
        }
        self.pictures += url.len();
        Some(DocumentBlock { kind: "image".to_owned(), url: Some(url), ..DocumentBlock::default() })
    }

    /// Adds a block while the file's limits allow.
    fn push(&mut self, out: &mut Vec<DocumentBlock>, block: DocumentBlock) {
        let text = block.text.as_ref().map_or(0, String::len) + block.rows.iter().flatten().map(|cell| cell.len() + 1).sum::<usize>();
        if self.blocks >= MOST_BLOCKS || self.text + text > MOST_TEXT {
            self.cut = true;
            return;
        }
        self.blocks += 1;
        self.text += text;
        out.push(block);
    }

    /// A part's relationships: id to the part it names.
    fn relations(&mut self, part: &str) -> HashMap<String, String> {
        let (folder, name) = part.rsplit_once('/').unwrap_or(("", part));
        let Some(xml) = self.xml(&format!("{folder}/_rels/{name}.rels")) else { return HashMap::new() };
        let Ok(document) = Document::parse(&xml) else { return HashMap::new() };
        document
            .root_element()
            .children()
            .filter(|node| node.attribute("TargetMode") != Some("External"))
            .filter_map(|node| Some((node.attribute("Id")?.to_owned(), resolve(folder, node.attribute("Target")?))))
            .collect()
    }
}

/// A relationship's target as a name in the zip.
fn resolve(folder: &str, target: &str) -> String {
    let mut parts: Vec<&str> = if target.starts_with('/') { Vec::new() } else { folder.split('/').filter(|part| !part.is_empty()).collect() };
    for part in target.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    parts.join("/")
}

fn name<'a>(node: Node<'a, '_>) -> &'a str {
    node.tag_name().name()
}

/// An attribute by its local name, whatever its namespace.
fn attr<'a>(node: Node<'a, '_>, local: &str) -> Option<&'a str> {
    node.attributes().find(|attribute| attribute.name() == local).map(|attribute| attribute.value())
}

fn child<'a, 'i>(node: Node<'a, 'i>, local: &str) -> Option<Node<'a, 'i>> {
    node.children().find(|child| name(*child) == local)
}

fn text_block(kind: &str, level: u32, text: String) -> DocumentBlock {
    DocumentBlock { kind: kind.to_owned(), level, text: Some(text), ..DocumentBlock::default() }
}

fn table_block(rows: Vec<Vec<String>>) -> DocumentBlock {
    DocumentBlock { kind: "table".to_owned(), rows, ..DocumentBlock::default() }
}

/// The text of a WordprocessingML or DrawingML node: its `t` elements, with tabs and breaks.
fn runs(node: Node) -> String {
    let mut out = String::new();
    for piece in node.descendants().filter(Node::is_element) {
        match name(piece) {
            "t" => out.push_str(piece.text().unwrap_or_default()),
            "tab" if piece.parent().is_some_and(|parent| name(parent) == "r") => out.push('\t'),
            "br" => out.push('\n'),
            _ => {}
        }
    }
    out
}

/// A table of WordprocessingML or DrawingML, whose rows are `tr` and cells `tc`.
fn grid(package: &mut Package, table: Node) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    for row in table.children().filter(|node| name(*node) == "tr") {
        if rows.len() == MOST_ROWS {
            package.cut = true;
            break;
        }
        rows.push(
            row.children()
                .filter(|node| name(*node) == "tc")
                .take(MOST_COLUMNS)
                .map(|cell| cell.descendants().filter(|node| name(*node) == "p").map(runs).collect::<Vec<_>>().join("\n"))
                .collect(),
        );
    }
    rows
}

fn pictures(package: &mut Package, node: Node, relations: &HashMap<String, String>, out: &mut Vec<DocumentBlock>) {
    for blip in node.descendants().filter(|node| name(*node) == "blip") {
        if let Some(target) = attr(blip, "embed").and_then(|id| relations.get(id)) {
            if let Some(block) = package.picture(target) {
                package.push(out, block);
            }
        }
    }
}

fn word(package: &mut Package) -> Result<Vec<DocumentSection>, String> {
    let xml = package.xml("word/document.xml").ok_or(BROKEN)?;
    let document = Document::parse(&xml).map_err(|_| BROKEN)?;
    let relations = package.relations("word/document.xml");
    let body = child(document.root_element(), "body").ok_or(BROKEN)?;
    let mut out = Vec::new();
    // Paragraphs and tables, wherever a content control or a change wraps them; a table's own paragraphs are its cells'.
    let mut waiting: Vec<Node> = body.children().collect();
    waiting.reverse();
    while let Some(node) = waiting.pop() {
        match name(node) {
            "p" => {
                let text = runs(node);
                let properties = child(node, "pPr");
                let style = properties.and_then(|p| child(p, "pStyle")).and_then(|s| attr(s, "val")).unwrap_or_default().to_ascii_lowercase();
                let list = properties.and_then(|p| child(p, "numPr"));
                if !text.trim().is_empty() {
                    let level = style.strip_prefix("heading").and_then(|level| level.trim().parse::<u32>().ok());
                    let block = if style == "title" {
                        text_block("heading", 1, text)
                    } else if let Some(level) = level {
                        text_block("heading", level.clamp(1, 6), text)
                    } else if list.is_some() || style.starts_with("list") {
                        let depth = list.and_then(|l| child(l, "ilvl")).and_then(|l| attr(l, "val")).and_then(|l| l.parse().ok()).unwrap_or(0u32);
                        text_block("item", depth.min(8), text)
                    } else {
                        text_block("text", 0, text)
                    };
                    package.push(&mut out, block);
                }
                pictures(package, node, &relations, &mut out);
            }
            "tbl" => {
                let rows = grid(package, node);
                package.push(&mut out, table_block(rows));
                pictures(package, node, &relations, &mut out);
            }
            _ => waiting.extend(node.children().filter(Node::is_element).collect::<Vec<_>>().into_iter().rev()),
        }
    }
    Ok(vec![section(None, out)])
}

fn slides(package: &mut Package) -> Result<Vec<DocumentSection>, String> {
    let xml = package.xml("ppt/presentation.xml").ok_or(BROKEN)?;
    let document = Document::parse(&xml).map_err(|_| BROKEN)?;
    let relations = package.relations("ppt/presentation.xml");
    let parts: Vec<String> = document
        .descendants()
        .filter(|node| name(*node) == "sldId")
        // `id` is the slide's number and `r:id` its relationship.
        .filter_map(|node| node.attributes().find(|a| a.name() == "id" && a.namespace().is_some()).and_then(|a| relations.get(a.value())))
        .cloned()
        .collect();
    let mut out = Vec::new();
    for part in parts {
        if out.len() == MOST_SECTIONS {
            package.cut = true;
            break;
        }
        let Some(xml) = package.xml(&part) else { continue };
        let Ok(slide) = Document::parse(&xml) else { continue };
        let relations = package.relations(&part);
        let mut title = None;
        let mut blocks = Vec::new();
        for shape in slide.descendants() {
            match name(shape) {
                "sp" => {
                    let holder = shape.descendants().find(|node| name(*node) == "ph").and_then(|ph| attr(ph, "type").or(Some("body")));
                    let Some(body) = child(shape, "txBody") else { continue };
                    if matches!(holder, Some("title" | "ctrTitle")) && title.is_none() {
                        title = Some(runs(body).replace('\n', " ").trim().to_owned()).filter(|text| !text.is_empty());
                        continue;
                    }
                    if matches!(holder, Some("sldNum" | "dt" | "ftr")) {
                        continue;
                    }
                    for paragraph in body.children().filter(|node| name(*node) == "p") {
                        let text = runs(paragraph);
                        if text.trim().is_empty() {
                            continue;
                        }
                        let properties = child(paragraph, "pPr");
                        let depth = properties.and_then(|p| attr(p, "lvl")).and_then(|l| l.parse::<u32>().ok()).unwrap_or(0);
                        // A body placeholder's lines are bulleted by the layout, which is not read.
                        let bulleted = properties.is_some_and(|p| child(p, "buChar").is_some() || child(p, "buAutoNum").is_some())
                            || (matches!(holder, Some("body")) && properties.is_none_or(|p| child(p, "buNone").is_none()));
                        let block = if bulleted { text_block("item", depth.min(8), text) } else { text_block("text", 0, text) };
                        package.push(&mut blocks, block);
                    }
                }
                "graphicFrame" => {
                    for table in shape.descendants().filter(|node| name(*node) == "tbl") {
                        let rows = grid(package, table);
                        package.push(&mut blocks, table_block(rows));
                    }
                }
                "pic" => pictures(package, shape, &relations, &mut blocks),
                _ => {}
            }
        }
        out.push(section(title, blocks));
    }
    Ok(out)
}

/// The column of a cell reference such as `AB12`, the first being 0.
fn column(reference: &str) -> usize {
    reference
        .bytes()
        .take_while(u8::is_ascii_alphabetic)
        .fold(0usize, |n, b| n.saturating_mul(26).saturating_add(usize::from(b.to_ascii_uppercase() - b'A') + 1))
        .saturating_sub(1)
}

/// A spreadsheet's day number as a date, with the time of day where it has one.
fn date(serial: f64) -> Option<String> {
    if !(0.0..2_958_466.0).contains(&serial) {
        return None;
    }
    let start = chrono::NaiveDate::from_ymd_opt(1899, 12, 30)?.and_hms_opt(0, 0, 0)?;
    let at = start + chrono::Duration::seconds((serial * 86_400.0).round() as i64);
    let format = if serial < 1.0 {
        "%H:%M"
    } else if serial.fract() == 0.0 {
        "%Y-%m-%d"
    } else {
        "%Y-%m-%d %H:%M"
    };
    Some(at.format(format).to_string())
}

/// Which cell styles show a number as a date or time.
fn date_styles(package: &mut Package) -> Vec<bool> {
    let Some(xml) = package.xml("xl/styles.xml") else { return Vec::new() };
    let Ok(document) = Document::parse(&xml) else { return Vec::new() };
    let custom: HashMap<&str, &str> =
        document.descendants().filter(|node| name(*node) == "numFmt").filter_map(|node| Some((attr(node, "numFmtId")?, attr(node, "formatCode")?))).collect();
    let Some(formats) = document.descendants().find(|node| name(*node) == "cellXfs") else { return Vec::new() };
    formats
        .children()
        .filter(|node| name(*node) == "xf")
        .map(|xf| {
            let id = attr(xf, "numFmtId").unwrap_or("0");
            match custom.get(id) {
                // Quoted words and colours in brackets are not date letters.
                Some(code) => {
                    let mut quoted = false;
                    code.chars().any(|c| {
                        if c == '"' || c == '[' || c == ']' {
                            quoted = c == '[' || (c == '"' && !quoted);
                        }
                        !quoted && matches!(c.to_ascii_lowercase(), 'y' | 'd' | 'h')
                    })
                }
                None => matches!(id.parse::<u32>(), Ok(14..=22 | 45..=47)),
            }
        })
        .collect()
}

/// Cells put at their places, with empty rows and columns at the end dropped.
#[derive(Default)]
struct Cells(Vec<Vec<String>>);

impl Cells {
    fn set(&mut self, row: usize, column: usize, value: String) -> bool {
        if value.is_empty() {
            return true;
        }
        if row >= MOST_ROWS || column >= MOST_COLUMNS {
            return false;
        }
        if self.0.len() <= row {
            self.0.resize(row + 1, Vec::new());
        }
        if self.0[row].len() <= column {
            self.0[row].resize(column + 1, String::new());
        }
        self.0[row][column] = value;
        true
    }

    fn rows(mut self) -> Vec<Vec<String>> {
        let width = self.0.iter().map(Vec::len).max().unwrap_or(0);
        for row in &mut self.0 {
            row.resize(width, String::new());
        }
        self.0
    }
}

fn sheets(package: &mut Package) -> Result<Vec<DocumentSection>, String> {
    let xml = package.xml("xl/workbook.xml").ok_or(BROKEN)?;
    let workbook = Document::parse(&xml).map_err(|_| BROKEN)?;
    let relations = package.relations("xl/workbook.xml");
    let shared: Vec<String> = package
        .xml("xl/sharedStrings.xml")
        .and_then(|xml| {
            let document = Document::parse(&xml).ok()?;
            Some(
                document
                    .root_element()
                    .children()
                    .filter(|node| name(*node) == "si")
                    // Phonetic guides (`rPh`) are not part of the text.
                    .map(|item| {
                        item.descendants()
                            .filter(|node| name(*node) == "t" && node.parent().is_none_or(|p| name(p) != "rPh"))
                            .filter_map(|node| node.text())
                            .collect()
                    })
                    .collect(),
            )
        })
        .unwrap_or_default();
    let dates = date_styles(package);
    let mut out = Vec::new();
    for sheet in workbook.descendants().filter(|node| name(*node) == "sheet") {
        if out.len() == MOST_SECTIONS.min(30) {
            package.cut = true;
            break;
        }
        let title = attr(sheet, "name").unwrap_or_default().to_owned();
        let id = sheet.attributes().find(|a| a.name() == "id" && a.namespace().is_some()).map(|a| a.value());
        let Some(xml) = id.and_then(|id| relations.get(id)).and_then(|part| package.xml(part)) else { continue };
        let Ok(document) = Document::parse(&xml) else { continue };
        let mut cells = Cells::default();
        let mut row = 0usize;
        for line in document.descendants().filter(|node| name(*node) == "row") {
            row = attr(line, "r").and_then(|r| r.parse::<usize>().ok()).map_or(row, |r| r.saturating_sub(1));
            let mut at = 0usize;
            for cell in line.children().filter(|node| name(*node) == "c") {
                at = attr(cell, "r").map_or(at, column);
                let stored = child(cell, "v").and_then(|v| v.text()).unwrap_or_default();
                let value = match attr(cell, "t") {
                    Some("s") => stored.parse::<usize>().ok().and_then(|i| shared.get(i)).cloned().unwrap_or_default(),
                    Some("inlineStr") => child(cell, "is").map(runs).unwrap_or_default(),
                    Some("b") => if stored == "1" { "TRUE" } else { "FALSE" }.to_owned(),
                    Some("str" | "e") => stored.to_owned(),
                    _ => {
                        let styled = attr(cell, "s").and_then(|s| s.parse::<usize>().ok()).and_then(|s| dates.get(s)) == Some(&true);
                        let number = stored.parse::<f64>().ok();
                        match number {
                            Some(number) if styled => date(number).unwrap_or_else(|| stored.to_owned()),
                            // Fifteen digits, as a spreadsheet shows: 0.1+0.2 is 0.3.
                            Some(number) if number.fract() != 0.0 => {
                                format!("{:.14e}", number).parse::<f64>().map_or_else(|_| stored.to_owned(), |n| n.to_string())
                            }
                            Some(number) if number.abs() < 1e15 => format!("{number:.0}"),
                            _ => stored.to_owned(),
                        }
                    }
                };
                if !cells.set(row, at, value) {
                    package.cut = true;
                }
                at += 1;
            }
            row += 1;
        }
        let mut blocks = Vec::new();
        let rows = cells.rows();
        if !rows.is_empty() {
            package.push(&mut blocks, table_block(rows));
        }
        out.push(section(Some(title), blocks));
    }
    Ok(out)
}

/// The text of an OpenDocument paragraph, with its spaces, tabs and breaks, which are elements there.
fn open_text(node: Node) -> String {
    let mut out = String::new();
    for piece in node.descendants() {
        if piece.is_text() {
            // A note's or a comment's text is not the paragraph's.
            if !piece.ancestors().take_while(|a| *a != node).any(|a| matches!(name(a), "note" | "annotation")) {
                out.push_str(piece.text().unwrap_or_default());
            }
        } else {
            match name(piece) {
                "s" => out.push_str(&" ".repeat(attr(piece, "c").and_then(|c| c.parse().ok()).unwrap_or(1).min(80))),
                "tab" => out.push('\t'),
                "line-break" => out.push('\n'),
                _ => {}
            }
        }
    }
    out
}

fn open_table(package: &mut Package, table: Node) -> Vec<Vec<String>> {
    let mut cells = Cells::default();
    let repeats = |node: Node, local: &str| attr(node, local).and_then(|n| n.parse::<usize>().ok()).unwrap_or(1).max(1);
    let mut row = 0usize;
    for line in table.descendants().filter(|node| name(*node) == "table-row") {
        // A sheet repeats its last empty row and cell to its full size: those hold nothing and are only counted.
        for _ in 0..repeats(line, "number-rows-repeated").min(MOST_ROWS + 1) {
            let mut at = 0usize;
            for cell in line.children().filter(|node| matches!(name(*node), "table-cell" | "covered-table-cell")) {
                let value = cell.children().filter(|node| name(*node) == "p").map(open_text).collect::<Vec<_>>().join("\n");
                let times = repeats(cell, "number-columns-repeated");
                if !value.is_empty() {
                    for offset in 0..times.min(MOST_COLUMNS + 1) {
                        if !cells.set(row, at.saturating_add(offset), value.clone()) {
                            package.cut = true;
                        }
                    }
                }
                at = at.saturating_add(times);
            }
            row += 1;
        }
    }
    cells.rows()
}

/// The blocks under an OpenDocument node, in order. `depth` counts the lists around it.
fn open_blocks(package: &mut Package, root: Node, title: &mut Option<String>, out: &mut Vec<DocumentBlock>) {
    let mut waiting: Vec<(Node, u32)> = root.children().filter(Node::is_element).map(|node| (node, 0)).collect();
    waiting.reverse();
    while let Some((node, depth)) = waiting.pop() {
        let under = match name(node) {
            "h" => {
                let level = attr(node, "outline-level").and_then(|l| l.parse().ok()).unwrap_or(1u32);
                package.push(out, text_block("heading", level.clamp(1, 6), open_text(node)));
                Some(depth)
            }
            "p" => {
                let text = open_text(node);
                if !text.trim().is_empty() {
                    let style = attr(node, "style-name").unwrap_or_default();
                    let block = if style == "Title" {
                        text_block("heading", 1, text)
                    } else if depth > 0 {
                        text_block("item", depth - 1, text)
                    } else {
                        text_block("text", 0, text)
                    };
                    package.push(out, block);
                }
                Some(depth)
            }
            "list" => Some((depth + 1).min(9)),
            "table" => {
                let rows = open_table(package, node);
                package.push(out, table_block(rows));
                continue;
            }
            "image" => {
                if let Some(block) = attr(node, "href").and_then(|href| package.picture(href.trim_start_matches("./"))) {
                    package.push(out, block);
                }
                continue;
            }
            "frame" if attr(node, "class") == Some("title") && title.is_none() => {
                let text = node.descendants().filter(|n| name(*n) == "p").map(open_text).collect::<Vec<_>>().join(" ");
                *title = Some(text.trim().to_owned()).filter(|text| !text.is_empty());
                continue;
            }
            "frame" if matches!(attr(node, "class"), Some("page-number" | "date-time" | "footer")) => continue,
            "notes" | "annotation" | "note" | "tracked-changes" => continue,
            _ => Some(depth),
        };
        // A paragraph holds pictures and frames; its text is already taken.
        if let Some(depth) = under {
            let children: Vec<_> = node
                .children()
                .filter(Node::is_element)
                .filter(|child| !matches!(name(node), "p" | "h") || matches!(name(*child), "frame"))
                .map(|child| (child, depth))
                .collect();
            waiting.extend(children.into_iter().rev());
        }
    }
}

fn open_document(package: &mut Package) -> Result<(&'static str, Vec<DocumentSection>), String> {
    let xml = package.xml("content.xml").ok_or(BROKEN)?;
    let document = Document::parse(&xml).map_err(|_| BROKEN)?;
    let body = child(document.root_element(), "body").and_then(|body| body.first_element_child()).ok_or(BROKEN)?;
    let mut out = Vec::new();
    let layout = match name(body) {
        "presentation" => {
            for page in body.children().filter(|node| name(*node) == "page").take(MOST_SECTIONS) {
                let mut title = None;
                let mut blocks = Vec::new();
                open_blocks(package, page, &mut title, &mut blocks);
                out.push(section(title, blocks));
            }
            "slides"
        }
        "spreadsheet" => {
            for table in body.children().filter(|node| name(*node) == "table").take(30) {
                let rows = open_table(package, table);
                let mut blocks = Vec::new();
                if !rows.is_empty() {
                    package.push(&mut blocks, table_block(rows));
                }
                out.push(section(attr(table, "name").map(str::to_owned), blocks));
            }
            "sheets"
        }
        _ => {
            let mut blocks = Vec::new();
            open_blocks(package, body, &mut None, &mut blocks);
            out.push(section(None, blocks));
            "document"
        }
    };
    Ok((layout, out))
}

pub fn read(path: &Path, format: Format) -> Result<DocumentView, String> {
    let mut package = Package::open(path)?;
    let (layout, sections) = match format {
        Format::Word => ("document", word(&mut package)?),
        Format::Slides => ("slides", slides(&mut package)?),
        Format::Sheets => ("sheets", sheets(&mut package)?),
        Format::Open => open_document(&mut package)?,
    };
    Ok(DocumentView { kind: layout.to_owned(), sections, cut: package.cut, ..DocumentView::default() })
}
