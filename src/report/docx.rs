//! Word-Bericht (Office Open XML, .docx) – direkt als ZIP mit WordprocessingML erzeugt.
//! Formatvorlagen (Überschrift 1/2, Beschriftung), Inhaltsverzeichnis-Feld,
//! Tabellen mit wiederholter Kopfzeile, Abbildungen, Kopf-/Fußzeile mit Seitenzahl.

use std::io::{Cursor, Write};
use std::path::Path;

use anyhow::{Context, Result};
use zip::write::SimpleFileOptions;

use super::document::{Block, Composed, ReportData, column_widths, creation_stamp, split_columns, text_lines, xml_escape as x};
use super::model::{Table, Value};
use crate::APP_NAME;

/// Nutzbare Breite bei A4 mit 2 cm Rändern: 17 cm
const CONTENT_EMU: i64 = 6_120_000;
const CONTENT_TWIPS: i64 = 9638;
const MAX_COLUMNS: usize = 8;

fn run(text: &str, bold: bool, italic: bool, size_half_pt: Option<u32>, color: Option<&str>) -> String {
    let mut rpr = String::new();
    if bold {
        rpr.push_str("<w:b/>");
    }
    if italic {
        rpr.push_str("<w:i/>");
    }
    if let Some(c) = color {
        rpr.push_str(&format!("<w:color w:val=\"{c}\"/>"));
    }
    if let Some(s) = size_half_pt {
        rpr.push_str(&format!("<w:sz w:val=\"{s}\"/><w:szCs w:val=\"{s}\"/>"));
    }
    let rpr = if rpr.is_empty() { String::new() } else { format!("<w:rPr>{rpr}</w:rPr>") };
    let lines: Vec<String> = text_lines(text)
        .iter()
        .map(|line| format!("<w:t xml:space=\"preserve\">{}</w:t>", x(line)))
        .collect();
    format!("<w:r>{rpr}{}</w:r>", lines.join("<w:br/>"))
}

fn para(style: Option<&str>, runs: &str, extra_ppr: &str) -> String {
    let st = style.map(|s| format!("<w:pStyle w:val=\"{s}\"/>")).unwrap_or_default();
    format!("<w:p><w:pPr>{st}{extra_ppr}</w:pPr>{runs}</w:p>")
}

fn table_xml(t: &Table) -> String {
    if t.headers.len() > MAX_COLUMNS {
        return split_columns(t, MAX_COLUMNS).iter().map(table_xml).collect();
    }
    let ncol = t.headers.len().max(1);
    let cells = t.display_rows();
    // Tabellentext 8,5 pt, Zellrand 85 Twips
    let widths: Vec<i64> = column_widths(&t.headers, &cells, 8.5, 4.5, CONTENT_TWIPS as f64 / 20.0)
        .iter()
        .map(|w| (w * 20.0) as i64)
        .collect();
    let mut s = String::new();
    if !t.title.is_empty() {
        s.push_str(&para(Some("Tabellentitel"), &run(&t.title, true, false, None, None), "<w:keepNext/>"));
    }
    s.push_str(&format!("<w:tbl><w:tblPr><w:tblStyle w:val=\"Messtabelle\"/><w:tblW w:w=\"{}\" w:type=\"dxa\"/><w:tblLayout w:type=\"fixed\"/><w:tblLook w:val=\"04A0\" w:firstRow=\"1\" w:lastRow=\"0\" w:firstColumn=\"0\" w:lastColumn=\"0\" w:noHBand=\"0\" w:noVBand=\"1\"/></w:tblPr>", widths.iter().sum::<i64>()));
    s.push_str("<w:tblGrid>");
    for w in &widths {
        s.push_str(&format!("<w:gridCol w:w=\"{w}\"/>"));
    }
    s.push_str("</w:tblGrid>");
    // Kopfzeile (wird auf Folgeseiten wiederholt)
    s.push_str("<w:tr><w:trPr><w:tblHeader/><w:cantSplit/></w:trPr>");
    for (h, w) in t.headers.iter().zip(&widths) {
        s.push_str(&format!(
            "<w:tc><w:tcPr><w:tcW w:w=\"{w}\" w:type=\"dxa\"/><w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"DCE6F2\"/></w:tcPr>{}</w:tc>",
            para(Some("Tabellentext"), &run(h, true, false, None, None), "")
        ));
    }
    s.push_str("</w:tr>");
    for (i, r) in t.rows.iter().enumerate() {
        s.push_str("<w:tr><w:trPr><w:cantSplit/></w:trPr>");
        for c in 0..ncol {
            let v = r.get(c);
            let num = matches!(v, Some(Value::Num(_) | Value::Int(_)));
            let text = cells[i].get(c).map(String::as_str).unwrap_or_default();
            let w = widths[c];
            let shade = if i % 2 == 1 {
                "<w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"F4F6F9\"/>"
            } else {
                ""
            };
            s.push_str(&format!(
                "<w:tc><w:tcPr><w:tcW w:w=\"{w}\" w:type=\"dxa\"/>{shade}</w:tcPr>{}</w:tc>",
                para(
                    Some("Tabellentext"),
                    &run(text, false, false, None, None),
                    if num { "<w:jc w:val=\"right\"/>" } else { "" }
                )
            ));
        }
        s.push_str("</w:tr>");
    }
    s.push_str("</w:tbl>");
    if let Some(n) = &t.note {
        s.push_str(&para(Some("Hinweis"), &run(n, false, true, None, None), ""));
    } else {
        s.push_str(&para(None, "", "<w:spacing w:after=\"60\"/>"));
    }
    s
}

fn image_xml(rel_id: &str, id: usize, name: &str, w_px: u32, h_px: u32) -> String {
    let cx = CONTENT_EMU;
    let cy = (CONTENT_EMU as f64 * h_px as f64 / w_px as f64) as i64;
    let name = x(name);
    format!(
        r#"<w:p><w:pPr><w:pStyle w:val="Abbildung"/><w:keepNext/></w:pPr><w:r><w:drawing><wp:inline distT="0" distB="0" distL="0" distR="0"><wp:extent cx="{cx}" cy="{cy}"/><wp:docPr id="{id}" name="{name}"/><wp:cNvGraphicFramePr><a:graphicFrameLocks xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" noChangeAspect="1"/></wp:cNvGraphicFramePr><a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:nvPicPr><pic:cNvPr id="{id}" name="{name}"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="{rel_id}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#
    )
}

fn field(instr: &str, placeholder: &str) -> String {
    format!(
        "<w:r><w:fldChar w:fldCharType=\"begin\"/></w:r><w:r><w:instrText xml:space=\"preserve\"> {instr} </w:instrText></w:r><w:r><w:fldChar w:fldCharType=\"separate\"/></w:r>{}<w:r><w:fldChar w:fldCharType=\"end\"/></w:r>",
        run(placeholder, false, false, None, None)
    )
}

fn document_xml(data: &ReportData, composed: &Composed) -> String {
    let mut b = String::new();
    // Deckblatt
    b.push_str(&para(
        None,
        &run(APP_NAME, true, false, Some(22), Some("1C4D85")),
        "<w:spacing w:before=\"0\" w:after=\"1600\"/>",
    ));
    let title = data.meta.title_or_default();
    b.push_str(&para(Some("Title"), &run(title, false, false, None, None), ""));
    if !data.meta.subtitle.trim().is_empty() {
        b.push_str(&para(Some("Subtitle"), &run(&data.meta.subtitle, false, false, None, None), ""));
    }
    let rows = data.meta.rows();
    if !rows.is_empty() {
        let mut t = Table::new("", &[tr!("Angabe", "Field"), tr!("Inhalt", "Value")]);
        for (k, v) in rows {
            t.push(vec![Value::Text(k), Value::Text(v)]);
        }
        b.push_str(&para(None, "", "<w:spacing w:before=\"600\"/>"));
        b.push_str(&table_xml(&t));
    }
    b.push_str(&para(
        None,
        &run(&creation_stamp(), false, true, Some(16), Some("666666")),
        "<w:spacing w:before=\"1200\"/>",
    ));
    b.push_str("<w:p><w:r><w:br w:type=\"page\"/></w:r></w:p>");
    // Inhaltsverzeichnis (Word aktualisiert es beim Öffnen, siehe settings.xml)
    b.push_str(&para(Some("TOCHeading"), &run(tr!("Inhalt", "Contents"), false, false, None, None), ""));
    b.push_str(&para(
        None,
        &field(
            "TOC \\o \"1-2\" \\h \\z \\u",
            tr!(
                "Inhaltsverzeichnis wird beim Öffnen aktualisiert (F9).",
                "The table of contents updates when the document opens (F9)."
            ),
        ),
        "",
    ));
    // kein Seitenumbruch nötig: „Überschrift 1“ beginnt immer auf einer neuen Seite

    for blk in &composed.blocks {
        match blk {
            Block::Heading(level, s) => {
                let st = if *level == 1 { "Heading1" } else { "Heading2" };
                b.push_str(&para(Some(st), &run(s, false, false, None, None), ""));
            }
            Block::Paragraph(s) => b.push_str(&para(None, &run(s, false, false, None, None), "")),
            Block::Bullets(items) => {
                for it in items {
                    b.push_str(&para(
                        Some("Aufzaehlung"),
                        &format!("{}{}", run("•\t", false, false, None, Some("1C4D85")), run(it, false, false, None, None)),
                        "",
                    ));
                }
            }
            Block::Table(t) => b.push_str(&table_xml(t)),
            Block::Figure(i) => {
                let f = &composed.figures[*i];
                b.push_str(&image_xml(
                    &format!("rIdImg{i}"),
                    i + 1,
                    &tr_fmt!("Abbildung {}", "Figure {}", i + 1),
                    f.width,
                    f.height,
                ));
                b.push_str(&para(Some("Caption"), &run(&f.caption, false, false, None, None), ""));
            }
            Block::PageBreak => b.push_str("<w:p><w:r><w:br w:type=\"page\"/></w:r></w:p>"),
        }
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><w:body>{b}<w:sectPr><w:headerReference w:type="default" r:id="rIdHeader"/><w:footerReference w:type="default" r:id="rIdFooter"/><w:pgSz w:w="11906" w:h="16838"/><w:pgMar w:top="1418" w:right="1134" w:bottom="1134" w:left="1134" w:header="567" w:footer="567" w:gutter="0"/><w:titlePg/></w:sectPr></w:body></w:document>"#
    )
}

const STYLES: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="Calibri" w:hAnsi="Calibri" w:eastAsia="Calibri" w:cs="Calibri"/><w:sz w:val="21"/><w:szCs w:val="21"/><w:lang w:val="de-DE"/></w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after="100" w:line="264" w:lineRule="auto"/></w:pPr></w:pPrDefault></w:docDefaults>
<w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:qFormat/></w:style>
<w:style w:type="paragraph" w:styleId="Title"><w:name w:val="Title"/><w:basedOn w:val="Normal"/><w:qFormat/><w:pPr><w:spacing w:after="200"/></w:pPr><w:rPr><w:b/><w:color w:val="1F1F1F"/><w:sz w:val="56"/><w:szCs w:val="56"/></w:rPr></w:style>
<w:style w:type="paragraph" w:styleId="Subtitle"><w:name w:val="Subtitle"/><w:basedOn w:val="Normal"/><w:qFormat/><w:rPr><w:color w:val="555555"/><w:sz w:val="30"/><w:szCs w:val="30"/></w:rPr></w:style>
<w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:keepNext/><w:keepLines/><w:pageBreakBefore/><w:pBdr><w:bottom w:val="single" w:sz="8" w:space="4" w:color="1C4D85"/></w:pBdr><w:spacing w:before="240" w:after="160"/><w:outlineLvl w:val="0"/></w:pPr><w:rPr><w:b/><w:color w:val="1C4D85"/><w:sz w:val="32"/><w:szCs w:val="32"/></w:rPr></w:style>
<w:style w:type="paragraph" w:styleId="Heading2"><w:name w:val="heading 2"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:keepNext/><w:keepLines/><w:spacing w:before="280" w:after="100"/><w:outlineLvl w:val="1"/></w:pPr><w:rPr><w:b/><w:color w:val="1C4D85"/><w:sz w:val="25"/><w:szCs w:val="25"/></w:rPr></w:style>
<w:style w:type="paragraph" w:styleId="TOCHeading"><w:name w:val="TOC Heading"/><w:basedOn w:val="Normal"/><w:pPr><w:spacing w:after="240"/></w:pPr><w:rPr><w:b/><w:color w:val="1C4D85"/><w:sz w:val="34"/></w:rPr></w:style>
<w:style w:type="paragraph" w:styleId="TOC1"><w:name w:val="toc 1"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:pPr><w:tabs><w:tab w:val="right" w:leader="dot" w:pos="9628"/></w:tabs><w:spacing w:before="120" w:after="40"/></w:pPr><w:rPr><w:b/></w:rPr></w:style>
<w:style w:type="paragraph" w:styleId="TOC2"><w:name w:val="toc 2"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:pPr><w:tabs><w:tab w:val="right" w:leader="dot" w:pos="9628"/></w:tabs><w:spacing w:after="20"/><w:ind w:left="284"/></w:pPr></w:style>
<w:style w:type="paragraph" w:styleId="Caption"><w:name w:val="caption"/><w:basedOn w:val="Normal"/><w:qFormat/><w:pPr><w:spacing w:after="240"/><w:jc w:val="center"/></w:pPr><w:rPr><w:i/><w:color w:val="555555"/><w:sz w:val="18"/></w:rPr></w:style>
<w:style w:type="paragraph" w:styleId="Abbildung"><w:name w:val="Abbildung"/><w:basedOn w:val="Normal"/><w:pPr><w:spacing w:before="120" w:after="40"/><w:jc w:val="center"/></w:pPr></w:style>
<w:style w:type="paragraph" w:styleId="Aufzaehlung"><w:name w:val="Aufzählung"/><w:basedOn w:val="Normal"/><w:pPr><w:tabs><w:tab w:val="left" w:pos="284"/></w:tabs><w:spacing w:after="60"/><w:ind w:left="284" w:hanging="284"/></w:pPr></w:style>
<w:style w:type="paragraph" w:styleId="Tabellentitel"><w:name w:val="Tabellentitel"/><w:basedOn w:val="Normal"/><w:pPr><w:keepNext/><w:spacing w:before="200" w:after="60"/></w:pPr><w:rPr><w:sz w:val="19"/></w:rPr></w:style>
<w:style w:type="paragraph" w:styleId="Tabellentext"><w:name w:val="Tabellentext"/><w:basedOn w:val="Normal"/><w:pPr><w:spacing w:before="20" w:after="20" w:line="240" w:lineRule="auto"/></w:pPr><w:rPr><w:sz w:val="17"/><w:szCs w:val="17"/></w:rPr></w:style>
<w:style w:type="paragraph" w:styleId="Hinweis"><w:name w:val="Hinweis"/><w:basedOn w:val="Normal"/><w:pPr><w:spacing w:before="40" w:after="160"/></w:pPr><w:rPr><w:color w:val="666666"/><w:sz w:val="16"/></w:rPr></w:style>
<w:style w:type="paragraph" w:styleId="Header"><w:name w:val="header"/><w:basedOn w:val="Normal"/><w:pPr><w:pBdr><w:bottom w:val="single" w:sz="4" w:space="4" w:color="BBBBBB"/></w:pBdr><w:tabs><w:tab w:val="right" w:pos="9638"/></w:tabs><w:spacing w:after="0"/></w:pPr><w:rPr><w:color w:val="666666"/><w:sz w:val="16"/></w:rPr></w:style>
<w:style w:type="paragraph" w:styleId="Footer"><w:name w:val="footer"/><w:basedOn w:val="Normal"/><w:pPr><w:pBdr><w:top w:val="single" w:sz="4" w:space="4" w:color="BBBBBB"/></w:pBdr><w:tabs><w:tab w:val="right" w:pos="9638"/></w:tabs><w:spacing w:after="0"/></w:pPr><w:rPr><w:color w:val="666666"/><w:sz w:val="16"/></w:rPr></w:style>
<w:style w:type="table" w:default="1" w:styleId="TableNormal"><w:name w:val="Normal Table"/><w:tblPr><w:tblInd w:w="0" w:type="dxa"/><w:tblCellMar><w:top w:w="0" w:type="dxa"/><w:left w:w="108" w:type="dxa"/><w:bottom w:w="0" w:type="dxa"/><w:right w:w="108" w:type="dxa"/></w:tblCellMar></w:tblPr></w:style>
<w:style w:type="table" w:styleId="Messtabelle"><w:name w:val="Messtabelle"/><w:basedOn w:val="TableNormal"/><w:tblPr><w:tblBorders><w:top w:val="single" w:sz="4" w:space="0" w:color="A6B4C8"/><w:left w:val="single" w:sz="4" w:space="0" w:color="A6B4C8"/><w:bottom w:val="single" w:sz="4" w:space="0" w:color="A6B4C8"/><w:right w:val="single" w:sz="4" w:space="0" w:color="A6B4C8"/><w:insideH w:val="single" w:sz="4" w:space="0" w:color="D0D7E2"/><w:insideV w:val="single" w:sz="4" w:space="0" w:color="D0D7E2"/></w:tblBorders><w:tblCellMar><w:left w:w="85" w:type="dxa"/><w:right w:w="85" w:type="dxa"/></w:tblCellMar></w:tblPr></w:style>
</w:styles>"#;

fn header_xml(title: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:p><w:pPr><w:pStyle w:val="Header"/></w:pPr>{}<w:r><w:tab/></w:r>{}</w:p></w:hdr>"#,
        run(title, false, false, None, None),
        run(APP_NAME, true, false, None, Some("1C4D85"))
    )
}

fn footer_xml(date: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:p><w:pPr><w:pStyle w:val="Footer"/></w:pPr>{}<w:r><w:tab/></w:r>{}{}{}{}</w:p></w:ftr>"#,
        run(date, false, false, None, None),
        run(tr!("Seite ", "Page "), false, false, None, None),
        field("PAGE", "1"),
        run(tr!(" von ", " of "), false, false, None, None),
        field("NUMPAGES", "1")
    )
}

pub fn render(data: &ReportData, composed: &Composed) -> Result<Vec<u8>> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opt = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let put = |zip: &mut zip::ZipWriter<Cursor<Vec<u8>>>, name: &str, bytes: &[u8], o: SimpleFileOptions| -> Result<()> {
        zip.start_file(name, o)?;
        zip.write_all(bytes)?;
        Ok(())
    };
    put(
        &mut zip,
        "[Content_Types].xml",
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/><Override PartName="/word/settings.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml"/><Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/><Override PartName="/word/footer1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml"/><Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/><Override PartName="/docProps/app.xml" ContentType="application/vnd.openxmlformats-officedocument.extended-properties+xml"/></Types>"#,
        opt,
    )?;
    put(
        &mut zip,
        "_rels/.rels",
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties" Target="docProps/app.xml"/></Relationships>"#,
        opt,
    )?;
    let mut rels = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rIdStyles" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/><Relationship Id="rIdSettings" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/><Relationship Id="rIdHeader" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/><Relationship Id="rIdFooter" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footer1.xml"/>"#,
    );
    for (i, f) in composed.figures.iter().enumerate() {
        rels.push_str(&format!(
            r#"<Relationship Id="rIdImg{i}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/image{}.png"/>"#,
            i + 1
        ));
        put(&mut zip, &format!("word/media/image{}.png", i + 1), &f.png, stored)?;
    }
    rels.push_str("</Relationships>");
    put(&mut zip, "word/_rels/document.xml.rels", rels.as_bytes(), opt)?;
    put(&mut zip, "word/document.xml", document_xml(data, composed).as_bytes(), opt)?;
    let styles = STYLES.replace("de-DE", tr!("de-DE", "en-US"));
    put(&mut zip, "word/styles.xml", styles.as_bytes(), opt)?;
    let decimal = tr!(",", ".");
    let separator = tr!(";", ",");
    put(
        &mut zip,
        "word/settings.xml",
        format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:settings xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:defaultTabStop w:val="708"/><w:characterSpacingControl w:val="doNotCompress"/><w:updateFields w:val="true"/><w:decimalSymbol w:val="{decimal}"/><w:listSeparator w:val="{separator}"/></w:settings>"#).as_bytes(),
        opt,
    )?;
    let title = data.meta.title_or_default();
    put(&mut zip, "word/header1.xml", header_xml(title).as_bytes(), opt)?;
    put(&mut zip, "word/footer1.xml", footer_xml(&data.meta.date).as_bytes(), opt)?;
    let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ");
    put(
        &mut zip,
        "docProps/core.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><dc:title>{}</dc:title><dc:subject>{}</dc:subject><dc:creator>{}</dc:creator><dcterms:created xsi:type="dcterms:W3CDTF">{now}</dcterms:created><dcterms:modified xsi:type="dcterms:W3CDTF">{now}</dcterms:modified></cp:coreProperties>"#,
            x(title),
            x(&data.meta.project),
            x(&data.meta.author)
        )
        .as_bytes(),
        opt,
    )?;
    put(
        &mut zip,
        "docProps/app.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties"><Application>{}</Application></Properties>"#,
            x(APP_NAME)
        )
        .as_bytes(),
        opt,
    )?;
    Ok(zip.finish()?.into_inner())
}

pub fn export(data: &ReportData, composed: &Composed, path: &Path) -> Result<()> {
    let bytes = render(data, composed)?;
    crate::io::write_atomic(path, |temp| Ok(std::fs::write(temp, bytes)?)).with_context(|| {
        tr_fmt!(
            "Word-Datei '{}' konnte nicht geschrieben werden",
            "Could not write Word file '{}'",
            path.display()
        )
    })
}
