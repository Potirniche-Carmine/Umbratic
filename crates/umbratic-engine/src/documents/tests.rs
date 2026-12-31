use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use zip::write::SimpleFileOptions;

use super::{converted, kind, page, view, Kind};

/// A PDF of `pages` empty pages of 200 by 100 points, each with a black square.
fn pdf(pages: usize) -> Vec<u8> {
    let kids: String = (0..pages).map(|i| format!("{} 0 R ", 4 + i)).collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {pages} >>"),
        "<< /Length 20 >>\nstream\n0 0 0 rg 0 0 50 50 re f\nendstream".to_owned(),
    ];
    objects.extend((0..pages).map(|_| "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 3 0 R >>".to_owned()));
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n{object}\nendobj\n", i + 1).bytes());
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
    for offset in offsets {
        out.extend(format!("{offset:010} 00000 n \n").bytes());
    }
    out.extend(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).bytes());
    out
}

fn archive(path: &Path, parts: &[(&str, &str)]) {
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    for (name, content) in parts {
        zip.start_file(*name, SimpleFileOptions::default()).unwrap();
        zip.write_all(content.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

async fn shown(path: &Path) -> crate::model::DocumentView {
    view(kind(path).unwrap(), path, std::fs::metadata(path).unwrap().len(), &path.parent().unwrap().join("cache")).await
}

fn texts(view: &crate::model::DocumentView) -> Vec<(String, String)> {
    view.sections
        .iter()
        .flat_map(|section| &section.blocks)
        .map(|block| (block.kind.clone(), block.text.clone().unwrap_or_else(|| block.rows.iter().map(|row| row.join("|")).collect::<Vec<_>>().join("/"))))
        .collect()
}

fn pairs(of: &[(&str, &str)]) -> Vec<(String, String)> {
    of.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect()
}

#[tokio::test]
async fn a_pdf_tells_its_pages_and_draws_one() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("two.pdf");
    std::fs::write(&path, pdf(2)).unwrap();
    let view = shown(&path).await;
    assert_eq!((view.kind.as_str(), view.page_total, view.pages.len()), ("pdf", 2, 2));
    assert_eq!((view.pages[0].width, view.pages[0].height), (200.0, 100.0));

    let drawn = page(Kind::Pdf, &path, 1, folder.path(), (1, 400)).await.unwrap();
    assert_eq!((drawn.width, drawn.height), (400, 200));
    assert!(drawn.url.starts_with("data:image/png;base64,"));
    assert!(page(Kind::Pdf, &path, 1, folder.path(), (2, 400)).await.is_err());
    // Widths are held to what is drawn.
    assert_eq!(page(Kind::Pdf, &path, 1, folder.path(), (0, 1_000_000)).await.unwrap().width, 2400);
}

#[tokio::test]
async fn broken_and_oversized_files_say_so() {
    let folder = tempfile::tempdir().unwrap();
    for (name, bytes) in [("junk.pdf", &b"not a pdf at all"[..]), ("cut.pdf", &pdf(1)[..40]), ("junk.docx", b"PK\x03\x04nothing"), ("junk.ppt", b"old")] {
        let path = folder.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        let view = shown(&path).await;
        // LibreOffice, where installed, may still make something of the old formats.
        if view.kind == "none" {
            assert!(view.message.is_some(), "{name}");
        }
        assert!(name == "junk.ppt" || view.kind == "none", "{name}: {}", view.kind);
    }
    let huge = view(Kind::Pdf, &folder.path().join("junk.pdf"), 1 << 30, folder.path()).await;
    assert_eq!(huge.message.as_deref(), Some("This file is too large to show here."));
}

#[tokio::test]
async fn a_word_document_reads_as_headings_lists_tables_and_pictures() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("a.docx");
    archive(
        &path,
        &[
            (
                "word/document.xml",
                r#"<w:document xmlns:w="w" xmlns:r="r" xmlns:a="a"><w:body>
            <w:p><w:pPr><w:pStyle w:val="Heading2"/></w:pPr><w:r><w:t>Plan</w:t></w:r></w:p>
            <w:sdt><w:sdtContent><w:p><w:r><w:t xml:space="preserve">Hello </w:t></w:r><w:r><w:t>there</w:t></w:r></w:p></w:sdtContent></w:sdt>
            <w:p><w:pPr><w:numPr><w:ilvl w:val="1"/></w:numPr></w:pPr><w:r><w:t>one</w:t></w:r></w:p>
            <w:tbl><w:tr><w:tc><w:p><w:r><w:t>a</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>b</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
            <w:p><w:r><w:drawing><a:blip r:embed="rId1"/></w:drawing></w:r></w:p>
        </w:body></w:document>"#,
            ),
            ("word/_rels/document.xml.rels", r#"<Relationships><Relationship Id="rId1" Target="media/p.png"/></Relationships>"#),
            ("word/media/p.png", "png"),
        ],
    );
    let view = shown(&path).await;
    assert_eq!(view.kind, "document");
    assert_eq!(texts(&view), pairs(&[("heading", "Plan"), ("text", "Hello there"), ("item", "one"), ("table", "a|b"), ("image", "")]));
    assert_eq!(view.sections[0].blocks[2].level, 1);
    assert_eq!(view.sections[0].blocks[4].url.as_deref(), Some("data:image/png;base64,cG5n"));
}

#[tokio::test]
async fn slides_and_sheets_read_in_their_order() {
    let folder = tempfile::tempdir().unwrap();
    let deck = folder.path().join("a.pptx");
    let slide = |title: &str| {
        format!(
            r#"<p:sld xmlns:p="p" xmlns:a="a"><p:cSld><p:spTree>
              <p:sp><p:nvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>{title}</a:t></a:r></a:p></p:txBody></p:sp>
              <p:sp><p:nvSpPr><p:nvPr><p:ph idx="1"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>point</a:t></a:r></a:p></p:txBody></p:sp>
            </p:spTree></p:cSld></p:sld>"#
        )
    };
    archive(
        &deck,
        &[
            (
                "ppt/presentation.xml",
                r#"<p:presentation xmlns:p="p" xmlns:r="r"><p:sldIdLst><p:sldId id="256" r:id="rId2"/><p:sldId id="257" r:id="rId1"/></p:sldIdLst></p:presentation>"#,
            ),
            (
                "ppt/_rels/presentation.xml.rels",
                r#"<Relationships><Relationship Id="rId1" Target="slides/slide1.xml"/><Relationship Id="rId2" Target="slides/slide2.xml"/></Relationships>"#,
            ),
            ("ppt/slides/slide1.xml", &slide("Second")),
            ("ppt/slides/slide2.xml", &slide("First")),
        ],
    );
    let view = shown(&deck).await;
    assert_eq!(view.kind, "slides");
    assert_eq!(view.sections.iter().map(|s| s.title.clone().unwrap()).collect::<Vec<_>>(), ["First", "Second"]);
    assert_eq!(view.sections[0].blocks[0].kind, "item");

    let book = folder.path().join("a.xlsx");
    archive(
        &book,
        &[
            ("xl/workbook.xml", r#"<workbook xmlns:r="r"><sheets><sheet name="Costs" sheetId="1" r:id="rId1"/></sheets></workbook>"#),
            ("xl/_rels/workbook.xml.rels", r#"<Relationships><Relationship Id="rId1" Target="worksheets/sheet1.xml"/></Relationships>"#),
            ("xl/sharedStrings.xml", "<sst><si><t>name</t></si></sst>"),
            ("xl/styles.xml", r#"<styleSheet><cellXfs><xf numFmtId="0"/><xf numFmtId="14"/></cellXfs></styleSheet>"#),
            (
                "xl/worksheets/sheet1.xml",
                r#"<worksheet><sheetData>
            <row r="1"><c r="A1" t="s"><v>0</v></c><c r="C1" t="inlineStr"><is><t>n</t></is></c></row>
            <row r="2"><c r="A2" s="1"><v>45292</v></c><c r="C2"><v>0.30000000000000004</v></c><c r="D2"><v>135.0</v></c></row>
            <row r="900000"><c r="ZZ900000"><v>1</v></c></row>
        </sheetData></worksheet>"#,
            ),
        ],
    );
    let view = shown(&book).await;
    assert_eq!((view.kind.as_str(), view.cut), ("sheets", true));
    assert_eq!(view.sections[0].title.as_deref(), Some("Costs"));
    assert_eq!(texts(&view), pairs(&[("table", "name||n|/2024-01-01||0.3|135")]));
}

#[tokio::test]
async fn open_documents_read() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("a.odt");
    archive(
        &path,
        &[(
            "content.xml",
            r#"<office:document-content xmlns:office="o" xmlns:text="t" xmlns:table="b"><office:body><office:text>
        <text:h text:outline-level="1">Top</text:h><text:p>a<text:s text:c="2"/>b</text:p>
        <text:list><text:list-item><text:p>one</text:p></text:list-item></text:list>
        <table:table><table:table-row table:number-rows-repeated="1000000"><table:table-cell table:number-columns-repeated="1000000"/></table:table-row></table:table>
        </office:text></office:body></office:document-content>"#,
        )],
    );
    let view = shown(&path).await;
    assert_eq!(texts(&view), pairs(&[("heading", "Top"), ("text", "a  b"), ("item", "one"), ("table", "")]));
}

#[tokio::test]
async fn bombs_and_entities_are_refused() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("entity.docx");
    archive(
        &path,
        &[(
            "word/document.xml",
            r#"<!DOCTYPE d [<!ENTITY x SYSTEM "file:///etc/passwd">]><w:document xmlns:w="w"><w:body><w:p><w:r><w:t>&x;</w:t></w:r></w:p></w:body></w:document>"#,
        )],
    );
    assert_eq!(shown(&path).await.kind, "none");

    // A part that unpacks to far more than a part may.
    let bomb = folder.path().join("bomb.docx");
    let large = " ".repeat(20 << 20);
    archive(&bomb, &[("word/document.xml", &large)]);
    assert!(std::fs::metadata(&bomb).unwrap().len() < 1 << 20);
    assert_eq!(shown(&bomb).await.kind, "none");
}

/// A stand-in for LibreOffice: a script that writes `input.pdf` to the `--outdir` folder.
#[cfg(unix)]
fn fake_soffice(folder: &Path, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let program = folder.join("soffice");
    std::fs::write(&program, format!("#!/bin/sh\nwhile [ $# -gt 0 ]; do [ \"$1\" = --outdir ] && out=$2; shift; done\n{body}\n")).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    program
}

#[cfg(unix)]
#[tokio::test]
async fn a_conversion_is_kept_until_the_file_changes_and_is_cut_off_in_time() {
    let folder = tempfile::tempdir().unwrap();
    let cache = folder.path().join("cache");
    let source = folder.path().join("a b.docx");
    std::fs::write(&source, "one").unwrap();
    let program = fake_soffice(folder.path(), "echo made > \"$out/input.pdf\"");
    let first = converted(&program, &source, &cache, Duration::from_secs(10)).await.unwrap();
    assert_eq!(std::fs::read_to_string(&first).unwrap(), "made\n");
    let failing = fake_soffice(folder.path(), "exit 1");
    assert_eq!(converted(&failing, &source, &cache, Duration::from_secs(10)).await.unwrap(), first);
    std::fs::write(&source, "changed").unwrap();
    assert!(converted(&failing, &source, &cache, Duration::from_secs(10)).await.is_err());
    // The failure is kept as well, until the file changes.
    let working = fake_soffice(folder.path(), "echo made > \"$out/input.pdf\"");
    assert!(converted(&working, &source, &cache, Duration::from_secs(10)).await.is_err());
    // A file already converted, or known to fail, does not wait for the one being converted.
    {
        let _turn = super::CONVERTING.lock().await;
        let known = tokio::time::timeout(Duration::from_secs(5), converted(&working, &source, &cache, Duration::from_secs(10))).await;
        assert!(known.expect("no waiting").is_err());
    }
    std::fs::write(&source, "changed again").unwrap();
    let slow = fake_soffice(folder.path(), "sleep 30");
    let error = converted(&slow, &source, &cache, Duration::from_millis(300)).await.unwrap_err();
    assert_eq!(error, "LibreOffice took too long to convert this file.");
    assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 1, "no work folder is left");
}
