//! Office Open XML (`.docx`, `.pptx`, `.xlsx`) and OpenDocument (`.odt`, `.odp`, `.ods`) read straight from their zip,
//! for a computer without LibreOffice. Every zip entry and XML document is bounded; `roxmltree` refuses DTDs.

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use roxmltree::{Document, Node};
use zip::ZipArchive;

use crate::artifacts::data_url;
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
        let mut out = Vec::new();
        self.zip.by_name(name).ok()?.take(most + 1).read_to_end(&mut out).ok()?;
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
        let url = data_url(media, &self.bytes(name, MOST_PICTURE)?);
        if self.pictures + url.len() > MOST_PICTURES_SENT {
            self.cut = true;
            return None;
        }
        self.pictures += url.len();
        Some(DocumentBlock { kind: "image".to_owned(), url: Some(url), ..DocumentBlock::default() })
    }

    fn push(&mut self, out: &mut Vec<DocumentBlock>, block: DocumentBlock) {
        let text = block.text.as_ref().map_or(0, String::len) + block.rows.iter().flatten().map(|c| c.len() + 1).sum::<usize>();
        if self.blocks >= MOST_BLOCKS || self.text + text > MOST_TEXT {
            self.cut = true;
            return;
        }
        self.blocks += 1;
        self.text += text;
        out.push(block);
    }

    fn relations(&mut self, part: &str) -> HashMap<String, String> {
        let (folder, name) = part.rsplit_once('/').unwrap_or(("", part));
        let Some(xml) = self.xml(&format!("{folder}/_rels/{name}.rels")) else { return HashMap::new() };
        let Ok(doc) = Document::parse(&xml) else { return HashMap::new() };
        doc.root_element()
            .children()
            .filter(|n| n.attribute("TargetMode") != Some("External"))
            .filter_map(|n| Some((n.attribute("Id")?.to_owned(), resolve(folder, n.attribute("Target")?))))
            .collect()
    }
}

fn resolve(folder: &str, target: &str) -> String {
    let mut parts: Vec<&str> = if target.starts_with('/') { Vec::new() } else { folder.split('/').filter(|p| !p.is_empty()).collect() };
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

fn tag<'a>(node: Node<'a, '_>) -> &'a str {
    node.tag_name().name()
}

fn attr<'a>(node: Node<'a, '_>, local: &str) -> Option<&'a str> {
    node.attributes().find(|a| a.name() == local).map(|a| a.value())
}

fn ns_id<'a>(node: Node<'a, '_>) -> Option<&'a str> {
    node.attributes().find(|a| a.name() == "id" && a.namespace().is_some()).map(|a| a.value())
}

fn child<'a, 'i>(node: Node<'a, 'i>, local: &str) -> Option<Node<'a, 'i>> {
    node.children().find(|c| tag(*c) == local)
}

fn text_block(kind: &str, level: u32, text: String) -> DocumentBlock {
    DocumentBlock { kind: kind.to_owned(), level, text: Some(text), ..DocumentBlock::default() }
}

fn table_block(rows: Vec<Vec<String>>) -> DocumentBlock {
    DocumentBlock { kind: "table".to_owned(), rows, ..DocumentBlock::default() }
}

fn runs(node: Node) -> String {
    let mut out = String::new();
    for piece in node.descendants().filter(Node::is_element) {
        match tag(piece) {
            "t" => out.push_str(piece.text().unwrap_or_default()),
            "tab" if piece.parent().is_some_and(|p| tag(p) == "r") => out.push('\t'),
            "br" => out.push('\n'),
            _ => {}
        }
    }
    out
}

fn grid(package: &mut Package, table: Node) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    for row in table.children().filter(|n| tag(*n) == "tr") {
        if rows.len() == MOST_ROWS {
            package.cut = true;
            break;
        }
        rows.push(
            row.children()
                .filter(|n| tag(*n) == "tc")
                .take(MOST_COLUMNS)
                .map(|c| c.descendants().filter(|n| tag(*n) == "p").map(runs).collect::<Vec<_>>().join("\n"))
                .collect(),
        );
    }
    rows
}

fn pictures(package: &mut Package, node: Node, relations: &HashMap<String, String>, out: &mut Vec<DocumentBlock>) {
    for blip in node.descendants().filter(|n| tag(*n) == "blip") {
        if let Some(block) = attr(blip, "embed").and_then(|id| relations.get(id)).and_then(|t| package.picture(t)) {
            package.push(out, block);
        }
    }
}

fn word(package: &mut Package) -> Result<Vec<DocumentSection>, String> {
    let xml = package.xml("word/document.xml").ok_or(BROKEN)?;
    let doc = Document::parse(&xml).map_err(|_| BROKEN)?;
    let relations = package.relations("word/document.xml");
    let body = child(doc.root_element(), "body").ok_or(BROKEN)?;
    let (mut out, mut waiting) = (Vec::new(), body.children().collect::<Vec<_>>());
    waiting.reverse();
    while let Some(node) = waiting.pop() {
        match tag(node) {
            "p" => {
                let text = runs(node);
                if !text.trim().is_empty() {
                    let props = child(node, "pPr");
                    let style = props.and_then(|p| child(p, "pStyle")).and_then(|s| attr(s, "val")).unwrap_or_default().to_ascii_lowercase();
                    let list = props.and_then(|p| child(p, "numPr"));
                    let block = if style == "title" {
                        text_block("heading", 1, text)
                    } else if let Some(lvl) = style.strip_prefix("heading").and_then(|l| l.trim().parse::<u32>().ok()) {
                        text_block("heading", lvl.clamp(1, 6), text)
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
    Ok(vec![DocumentSection { title: None, blocks: out }])
}

fn slide_paragraphs(package: &mut Package, body: Node, holder: Option<&str>, blocks: &mut Vec<DocumentBlock>) {
    for p in body.children().filter(|n| tag(*n) == "p") {
        let text = runs(p);
        if text.trim().is_empty() {
            continue;
        }
        let props = child(p, "pPr");
        let depth = props.and_then(|p| attr(p, "lvl")).and_then(|l| l.parse::<u32>().ok()).unwrap_or(0);
        let bulleted = props.is_some_and(|p| child(p, "buChar").is_some() || child(p, "buAutoNum").is_some())
            || (holder == Some("body") && props.is_none_or(|p| child(p, "buNone").is_none()));
        package.push(blocks, if bulleted { text_block("item", depth.min(8), text) } else { text_block("text", 0, text) });
    }
}

fn slides(package: &mut Package) -> Result<Vec<DocumentSection>, String> {
    let xml = package.xml("ppt/presentation.xml").ok_or(BROKEN)?;
    let doc = Document::parse(&xml).map_err(|_| BROKEN)?;
    let relations = package.relations("ppt/presentation.xml");
    let parts: Vec<String> = doc.descendants().filter(|n| tag(*n) == "sldId").filter_map(|n| relations.get(ns_id(n)?)).cloned().collect();
    let mut out = Vec::new();
    for part in parts {
        if out.len() == MOST_SECTIONS {
            package.cut = true;
            break;
        }
        let Some(xml) = package.xml(&part) else { continue };
        let Ok(slide) = Document::parse(&xml) else { continue };
        let relations = package.relations(&part);
        let (mut title, mut blocks) = (None, Vec::new());
        for shape in slide.descendants() {
            match tag(shape) {
                "sp" => {
                    let holder = shape.descendants().find(|n| tag(*n) == "ph").and_then(|ph| attr(ph, "type").or(Some("body")));
                    let Some(body) = child(shape, "txBody") else { continue };
                    if matches!(holder, Some("title" | "ctrTitle")) && title.is_none() {
                        title = Some(runs(body).replace('\n', " ").trim().to_owned()).filter(|t| !t.is_empty());
                        continue;
                    }
                    if matches!(holder, Some("sldNum" | "dt" | "ftr")) {
                        continue;
                    }
                    slide_paragraphs(package, body, holder, &mut blocks);
                }
                "graphicFrame" => {
                    for tbl in shape.descendants().filter(|n| tag(*n) == "tbl") {
                        let rows = grid(package, tbl);
                        package.push(&mut blocks, table_block(rows));
                    }
                }
                "pic" => pictures(package, shape, &relations, &mut blocks),
                _ => {}
            }
        }
        out.push(DocumentSection { title, blocks });
    }
    Ok(out)
}

fn column(reference: &str) -> usize {
    reference
        .bytes()
        .take_while(u8::is_ascii_alphabetic)
        .fold(0usize, |n, b| n.saturating_mul(26).saturating_add(usize::from(b.to_ascii_uppercase() - b'A') + 1))
        .saturating_sub(1)
}

fn date(serial: f64) -> Option<String> {
    if !(0.0..2_958_466.0).contains(&serial) {
        return None;
    }
    let at = chrono::NaiveDate::from_ymd_opt(1899, 12, 30)?.and_hms_opt(0, 0, 0)? + chrono::Duration::seconds((serial * 86_400.0).round() as i64);
    let fmt = if serial < 1.0 {
        "%H:%M"
    } else if serial.fract() == 0.0 {
        "%Y-%m-%d"
    } else {
        "%Y-%m-%d %H:%M"
    };
    Some(at.format(fmt).to_string())
}

fn date_styles(package: &mut Package) -> Vec<bool> {
    let Some(xml) = package.xml("xl/styles.xml") else { return Vec::new() };
    let Ok(doc) = Document::parse(&xml) else { return Vec::new() };
    let custom: HashMap<&str, &str> =
        doc.descendants().filter(|n| tag(*n) == "numFmt").filter_map(|n| Some((attr(n, "numFmtId")?, attr(n, "formatCode")?))).collect();
    let Some(xfs) = doc.descendants().find(|n| tag(*n) == "cellXfs") else { return Vec::new() };
    xfs.children()
        .filter(|n| tag(*n) == "xf")
        .map(|xf| {
            let id = attr(xf, "numFmtId").unwrap_or("0");
            match custom.get(id) {
                Some(code) => {
                    let mut quoted = false;
                    code.chars().any(|c| {
                        if matches!(c, '"' | '[' | ']') {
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

#[derive(Default)]
struct Cells(Vec<Vec<String>>);

impl Cells {
    fn set(&mut self, row: usize, col: usize, value: String) -> bool {
        if value.is_empty() {
            return true;
        }
        if row >= MOST_ROWS || col >= MOST_COLUMNS {
            return false;
        }
        if self.0.len() <= row {
            self.0.resize(row + 1, Vec::new());
        }
        if self.0[row].len() <= col {
            self.0[row].resize(col + 1, String::new());
        }
        self.0[row][col] = value;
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
            let doc = Document::parse(&xml).ok()?;
            Some(
                doc.root_element()
                    .children()
                    .filter(|n| tag(*n) == "si")
                    .map(|si| si.descendants().filter(|n| tag(*n) == "t" && n.parent().is_none_or(|p| tag(p) != "rPh")).filter_map(|n| n.text()).collect())
                    .collect(),
            )
        })
        .unwrap_or_default();
    let dates = date_styles(package);
    let mut out = Vec::new();
    for sheet in workbook.descendants().filter(|n| tag(*n) == "sheet") {
        if out.len() == MOST_SECTIONS.min(30) {
            package.cut = true;
            break;
        }
        let title = attr(sheet, "name").unwrap_or_default().to_owned();
        let Some(xml) = ns_id(sheet).and_then(|id| relations.get(id)).and_then(|part| package.xml(part)) else { continue };
        let Ok(doc) = Document::parse(&xml) else { continue };
        let (mut cells, mut row) = (Cells::default(), 0usize);
        for line in doc.descendants().filter(|n| tag(*n) == "row") {
            row = attr(line, "r").and_then(|r| r.parse::<usize>().ok()).map_or(row, |r| r.saturating_sub(1));
            let mut at = 0usize;
            for cell in line.children().filter(|n| tag(*n) == "c") {
                at = attr(cell, "r").map_or(at, column);
                let stored = child(cell, "v").and_then(|v| v.text()).unwrap_or_default();
                let value = match attr(cell, "t") {
                    Some("s") => stored.parse::<usize>().ok().and_then(|i| shared.get(i)).cloned().unwrap_or_default(),
                    Some("inlineStr") => child(cell, "is").map(runs).unwrap_or_default(),
                    Some("b") => if stored == "1" { "TRUE" } else { "FALSE" }.to_owned(),
                    Some("str" | "e") => stored.to_owned(),
                    _ => {
                        let styled = attr(cell, "s").and_then(|s| s.parse::<usize>().ok()).and_then(|s| dates.get(s)) == Some(&true);
                        match stored.parse::<f64>().ok() {
                            Some(n) if styled => date(n).unwrap_or_else(|| stored.to_owned()),
                            Some(n) if n.fract() != 0.0 => format!("{n:.14e}").parse::<f64>().map_or_else(|_| stored.to_owned(), |v| v.to_string()),
                            Some(n) if n.abs() < 1e15 => format!("{n:.0}"),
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
        out.push(DocumentSection { title: Some(title), blocks });
    }
    Ok(out)
}

fn open_text(node: Node) -> String {
    let mut out = String::new();
    for piece in node.descendants() {
        if piece.is_text() {
            if !piece.ancestors().take_while(|a| *a != node).any(|a| matches!(tag(a), "note" | "annotation")) {
                out.push_str(piece.text().unwrap_or_default());
            }
        } else {
            match tag(piece) {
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
    let (mut cells, mut row) = (Cells::default(), 0usize);
    let repeats = |n: Node, local: &str| attr(n, local).and_then(|v| v.parse::<usize>().ok()).unwrap_or(1).max(1);
    for line in table.descendants().filter(|n| tag(*n) == "table-row") {
        for _ in 0..repeats(line, "number-rows-repeated").min(MOST_ROWS + 1) {
            let mut at = 0usize;
            for cell in line.children().filter(|n| matches!(tag(*n), "table-cell" | "covered-table-cell")) {
                let value = cell.children().filter(|n| tag(*n) == "p").map(open_text).collect::<Vec<_>>().join("\n");
                let times = repeats(cell, "number-columns-repeated");
                if !value.is_empty() && (0..times.min(MOST_COLUMNS + 1)).any(|off| !cells.set(row, at.saturating_add(off), value.clone())) {
                    package.cut = true;
                }
                at = at.saturating_add(times);
            }
            row += 1;
        }
    }
    cells.rows()
}

fn open_blocks(package: &mut Package, root: Node, title: &mut Option<String>, out: &mut Vec<DocumentBlock>) {
    let mut waiting: Vec<(Node, u32)> = root.children().filter(Node::is_element).map(|n| (n, 0)).collect();
    waiting.reverse();
    while let Some((node, depth)) = waiting.pop() {
        let under = match tag(node) {
            "h" => {
                let lvl = attr(node, "outline-level").and_then(|l| l.parse().ok()).unwrap_or(1u32);
                package.push(out, text_block("heading", lvl.clamp(1, 6), open_text(node)));
                Some(depth)
            }
            "p" => {
                let text = open_text(node);
                if !text.trim().is_empty() {
                    let block = if attr(node, "style-name") == Some("Title") {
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
                if let Some(block) = attr(node, "href").and_then(|h| package.picture(h.trim_start_matches("./"))) {
                    package.push(out, block);
                }
                continue;
            }
            "frame" if attr(node, "class") == Some("title") && title.is_none() => {
                let text = node.descendants().filter(|n| tag(*n) == "p").map(open_text).collect::<Vec<_>>().join(" ");
                *title = Some(text.trim().to_owned()).filter(|t| !t.is_empty());
                continue;
            }
            "frame" if matches!(attr(node, "class"), Some("page-number" | "date-time" | "footer")) => continue,
            "notes" | "annotation" | "note" | "tracked-changes" => continue,
            _ => Some(depth),
        };
        if let Some(depth) = under {
            let children: Vec<_> =
                node.children().filter(Node::is_element).filter(|c| !matches!(tag(node), "p" | "h") || tag(*c) == "frame").map(|c| (c, depth)).collect();
            waiting.extend(children.into_iter().rev());
        }
    }
}

fn open_document(package: &mut Package) -> Result<(&'static str, Vec<DocumentSection>), String> {
    let xml = package.xml("content.xml").ok_or(BROKEN)?;
    let doc = Document::parse(&xml).map_err(|_| BROKEN)?;
    let body = child(doc.root_element(), "body").and_then(|b| b.first_element_child()).ok_or(BROKEN)?;
    let mut out = Vec::new();
    let layout = match tag(body) {
        "presentation" => {
            for page in body.children().filter(|n| tag(*n) == "page").take(MOST_SECTIONS) {
                let (mut title, mut blocks) = (None, Vec::new());
                open_blocks(package, page, &mut title, &mut blocks);
                out.push(DocumentSection { title, blocks });
            }
            "slides"
        }
        "spreadsheet" => {
            for table in body.children().filter(|n| tag(*n) == "table").take(30) {
                let (rows, mut blocks) = (open_table(package, table), Vec::new());
                if !rows.is_empty() {
                    package.push(&mut blocks, table_block(rows));
                }
                out.push(DocumentSection { title: attr(table, "name").map(str::to_owned), blocks });
            }
            "sheets"
        }
        _ => {
            let mut blocks = Vec::new();
            open_blocks(package, body, &mut None, &mut blocks);
            out.push(DocumentSection { title: None, blocks });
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
