//! Regressionen in erzeugten Berichten: Was im Dokument steht, muss den Messwerten entsprechen.

use std::io::{Cursor, Read};
use std::path::PathBuf;

use scientific_suite::acceptance::{ChannelProfile, Limits, TestProfile, evaluate};
use scientific_suite::acceptance_report;
use scientific_suite::data::{Channel, Dataset, XAxis};
use scientific_suite::report::document::{ReportData, ReportMeta, compose};
use scientific_suite::report::plots::{HEIGHT, WIDTH, render_rgb};
use scientific_suite::report::{AnalysisOutput, PlotSpec, Series, SeriesStyle, Table, docx, pdf, pptx};

const BLUE: [u8; 3] = [0, 83, 166];
const ORANGE: [u8; 3] = [224, 123, 0];

/// Umschließendes Rechteck (x0, x1, y0, y1) aller Pixel genau dieser Farbe ab Zeile `from`.
fn bounds(rgb: &[u8], color: [u8; 3], from: u32) -> Option<(u32, u32, u32, u32)> {
    let hits = rgb.as_chunks::<3>().0.iter().enumerate().filter(|(_, c)| **c == color);
    hits.map(|(i, _)| (i as u32 % WIDTH, i as u32 / WIDTH))
        .filter(|(_, y)| *y >= from)
        .fold(None, |b, (x, y)| {
            let (x0, x1, y0, y1) = b.unwrap_or((x, x, y, y));
            Some((x0.min(x), x1.max(x), y0.min(y), y1.max(y)))
        })
}

fn noise(n: usize) -> (Vec<f64>, Vec<f64>) {
    let mut state = 1u64;
    let y = (0..n).map(|_| {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (state >> 33) as f64 / (1u64 << 31) as f64 * 2.0 - 1.0
    });
    ((0..n).map(|i| i as f64 / 1000.0).collect(), y.collect())
}

#[test]
fn noisy_curves_show_no_peaks_beyond_the_data() {
    let (x, y) = noise(6000);
    // Grenzlinien bei ±3 spreizen die Achse auf -3,3 … 3,3; die Daten füllen ±1.
    let spec = PlotSpec::xy("Rauschen", "Zeit [s]", "U [V]", vec![Series::line("a", x, y)]).with_hlines(vec![(3.0, String::new()), (-3.0, String::new())]);
    let started = std::time::Instant::now();
    let rgb = render_rgb(&spec, WIDTH, HEIGHT).unwrap();
    assert!(started.elapsed().as_secs() < 5);
    let (x0, x1, top, bottom) = bounds(&rgb, BLUE, 0).unwrap();
    let plot_height = HEIGHT as f64 - 62.0 - 18.0 - 50.0;
    let expected = plot_height * 2.0 / 6.6;
    assert!(
        ((bottom - top) as f64 - expected).abs() < 12.0,
        "curve spans {} px, data {expected:.0} px",
        bottom - top
    );
    assert!(x0 >= 128 && x1 <= WIDTH - 18, "{x0}..{x1}");
}

#[test]
fn narrow_spectral_lines_are_drawn_without_breaks() {
    let n = 6000;
    let mut y = vec![0.0; n];
    for k in 1..20 {
        y[k * 300] = 1.0;
    }
    let spec = PlotSpec::xy("Spektrum", "f [Hz]", "A", vec![Series::line("a", (0..n).map(|i| i as f64).collect(), y)]);
    let rgb = render_rgb(&spec, WIDTH, HEIGHT).unwrap();
    let (_, _, top, bottom) = bounds(&rgb, BLUE, 0).unwrap();
    // In jeder Zeile zwischen Grundlinie und Spitze sind alle 19 Linien vorhanden.
    for row in top + 4..bottom - 4 {
        let line = &rgb[(row * WIDTH * 3) as usize..((row + 1) * WIDTH * 3) as usize];
        let blue: Vec<bool> = line.as_chunks::<3>().0.iter().map(|c| *c == BLUE).collect();
        let runs = blue.windows(2).filter(|w| !w[0] && w[1]).count();
        assert_eq!(runs, 19, "row {row}");
    }
}

#[test]
fn isolated_samples_between_gaps_stay_visible() {
    let y = (0..11).map(|i| if i % 2 == 0 { f64::NAN } else { i as f64 }).collect();
    let spec = PlotSpec::xy("Lücken", "t", "U", vec![Series::line("a", (0..11).map(f64::from).collect(), y)]);
    assert!(bounds(&render_rgb(&spec, WIDTH, HEIGHT).unwrap(), BLUE, 0).is_some());
}

#[test]
fn bars_stay_inside_the_axes() {
    let bars = Series::line("h", vec![2.0, 3.0, 5.0], vec![1.0, 5.0, 3.0]).with_style(SeriesStyle::Bars);
    let base = PlotSpec::xy("Balken", "Ordnung", "%", vec![bars]);
    let rgb = render_rgb(&base, WIDTH, HEIGHT).unwrap();
    // Balken sind halbtransparent: jede kräftig blaue Spalte links der Achse wäre ein Überlauf.
    let outside = rgb
        .as_chunks::<3>()
        .0
        .iter()
        .enumerate()
        .any(|(i, c)| (i as u32 % WIDTH) < 126 && c[2] > 150 && c[0] < 80);
    assert!(!outside);
}

#[test]
fn legend_sits_above_the_data_and_colours_differ_from_limit_lines() {
    let x: Vec<f64> = (0..2000).map(|i| i as f64 / 1000.0).collect();
    let mut peak = vec![0.0; 2000];
    peak[1850..1870].fill(10.0);
    let name = |k: usize| format!("Pruefstand3.Antriebsstrang.Getriebe.Lager_B_Seite.Beschleunigung_radial_gefiltert_Kanal_{k}");
    let spec = PlotSpec::xy(
        "Spitze rechts oben",
        "Zeit [s]",
        "Strom [A]",
        vec![Series::line(name(1), x.clone(), peak), Series::line(name(2), x.clone(), vec![0.1; 2000])],
    );
    let rgb = render_rgb(&spec, WIDTH, HEIGHT).unwrap();
    // Kräftiges Blau rechts der Legendensymbole ist nur die Spitze: durchgehend bis zur Grundlinie.
    let column: Vec<u32> = (100..HEIGHT)
        .filter(|row| (1050..1130).any(|c| rgb[((row * WIDTH + c) * 3) as usize..][..3] == BLUE))
        .collect();
    assert!(column.len() > 400, "{}", column.len());
    // (die zweite Kurve kreuzt sie knapp über der Grundlinie)
    assert!(column.windows(2).all(|w| w[1] - w[0] <= 5));
    assert!(bounds(&rgb, ORANGE, 100).is_some());

    // Vier Reihen müssen vier klar verschiedene Farben haben, keine davon rot wie die Grenzlinien.
    let four = (0..4).map(|k| Series::line(format!("K{k}"), x.clone(), vec![k as f64; 2000])).collect();
    let rgb = render_rgb(&PlotSpec::xy("Vier", "t", "U", four), WIDTH, HEIGHT).unwrap();
    let mut count = std::collections::HashMap::<[u8; 3], usize>::new();
    for c in rgb.as_chunks::<3>().0 {
        *count.entry(*c).or_default() += 1;
    }
    let strong: Vec<[u8; 3]> = count
        .into_iter()
        .filter(|(c, n)| *n > 1500 && c.iter().max().unwrap() - c.iter().min().unwrap() > 60)
        .map(|(c, _)| c)
        .collect();
    assert_eq!(strong.len(), 4, "{strong:?}");
    let distance = |a: [u8; 3], b: [u8; 3]| (0..3).map(|i| (a[i] as i32 - b[i] as i32).pow(2)).sum::<i32>();
    for (i, a) in strong.iter().enumerate() {
        assert!(distance(*a, [200, 30, 30]) > 5000, "{a:?}");
        assert!(strong[i + 1..].iter().all(|b| distance(*a, *b) > 5000), "{strong:?}");
    }
}

fn zip_entries(bytes: &[u8], prefix: &str) -> Vec<String> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let names: Vec<String> = zip.file_names_raw().map(|n| String::from_utf8_lossy(n).into_owned()).collect();
    let mut out = Vec::new();
    for name in names.iter().filter(|n| n.starts_with(prefix) && n.ends_with(".xml")) {
        let mut text = String::new();
        zip.by_name(name).unwrap().read_to_string(&mut text).unwrap();
        out.push(text);
    }
    out
}

fn sample_report() -> ReportData {
    let mut section = AnalysisOutput::new("Kapitel", "Ergebnis", "Kanal");
    section.summary = (1..=20).map(|k| format!("Aussage Nummer {k}.")).collect();
    let mut first = Table::new("Kennwerte", &["Kennwert", "Wert", "Einheit"]);
    first.push(vec!["Spitze".into(), 12.5.into(), "g".into()]);
    section.tables.push(first.with_note("Hinweis zu den Kennwerten"));
    let mut long = Table::new("Ereignisse", &["Nr.", "Beschreibung"]);
    for k in 0..40 {
        long.push(vec![k.into(), format!("Ereignis-{k}- {}", "mit langer Beschreibung ".repeat(15)).into()]);
    }
    section.tables.push(long.with_note("Hinweis zu den Ereignissen"));
    let mut wide = Table::new("Breit", &[]);
    wide.headers = (0..20).map(|k| format!("Spalte {k}")).collect();
    wide.push((0..20).map(|k| format!("Zelle-{k}-").into()).collect());
    section.tables.push(wide);
    ReportData {
        meta: ReportMeta {
            title: "Bericht".into(),
            comment: "Zeile 1\r\nZeile 2".into(),
            ..Default::default()
        },
        sections: vec![section],
        ..Default::default()
    }
}

#[test]
fn presentation_keeps_every_finding_note_and_table_cell() {
    let data = sample_report();
    let slides = zip_entries(&pptx::render(&data, &compose(&data).unwrap()).unwrap(), "ppt/slides/");
    let all = slides.concat();
    for k in 1..=20 {
        assert!(all.contains(&format!("Aussage Nummer {k}.")), "{k}");
    }
    for k in 0..40 {
        assert!(all.contains(&format!("Ereignis-{k}-")), "{k}");
    }
    for k in 0..20 {
        assert!(all.contains(&format!("Zelle-{k}-")), "{k}");
    }
    assert!(all.contains("Hinweis zu den Kennwerten") && all.contains("Hinweis zu den Ereignissen"));
    // Keine Tabelle reicht über den Folienrand hinaus.
    for slide in &slides {
        let Some(frame) = slide.split("<p:graphicFrame>").nth(1) else { continue };
        let number = |key: &str| frame.split(key).nth(1).unwrap().split('"').next().unwrap().parse::<i64>().unwrap();
        let rows: i64 = frame
            .split("<a:tr h=\"")
            .skip(1)
            .map(|r| r.split('"').next().unwrap().parse::<i64>().unwrap())
            .sum();
        assert!(number(" y=\"") + rows <= 6_858_000);
    }
}

#[test]
fn word_report_follows_the_schema_order_and_keeps_line_breaks() {
    let data = sample_report();
    let bytes = docx::render(&data, &compose(&data).unwrap()).unwrap();
    let word = zip_entries(&bytes, "word/");
    let find = |needle: &str| word.iter().find(|x| x.contains(needle)).unwrap();
    let styles = find("<w:styles");
    for style in styles.split("<w:pPr>").skip(1).map(|s| s.split("</w:pPr>").next().unwrap()) {
        let order: Vec<usize> = ["<w:keepNext", "<w:pBdr", "<w:tabs", "<w:spacing", "<w:ind", "<w:jc", "<w:outlineLvl"]
            .iter()
            .filter_map(|tag| style.find(tag))
            .collect();
        assert!(order.is_sorted(), "{style}");
    }
    let settings = find("<w:settings");
    assert!(settings.find("<w:defaultTabStop").unwrap() < settings.find("<w:updateFields").unwrap());
    let document = find("<w:document");
    assert!(document.contains("Zeile 1</w:t><w:br/><w:t xml:space=\"preserve\">Zeile 2"));
    // 20 Spalten: aufgeteilt, und keine Tabelle breiter als der Satzspiegel
    for grid in document.split("<w:tblGrid>").skip(1).map(|g| g.split("</w:tblGrid>").next().unwrap()) {
        let widths: Vec<i64> = grid.split("w:w=\"").skip(1).map(|w| w.split('"').next().unwrap().parse().unwrap()).collect();
        assert!(widths.len() <= 8);
        assert!(widths.iter().sum::<i64>() <= 9638, "{widths:?}");
    }
    assert!((0..20).all(|k| document.contains(&format!("Zelle-{k}-"))));
}

fn pdf_text(bytes: &[u8]) -> String {
    let mut out = Vec::new();
    let mut rest = bytes;
    let find = |data: &[u8], key: &[u8]| data.windows(key.len()).position(|w| w == key);
    while let Some(start) = find(rest, b"/Filter /FlateDecode >>\nstream\n") {
        let header = &rest[..start];
        let data = &rest[start + 31..];
        let end = find(data, b"\nendstream").unwrap();
        // Bilder überspringen
        if !header[header.len().saturating_sub(40)..].windows(7).any(|w| w == b"/Width ") && !header.ends_with(b"/BitsPerComponent 8 ") {
            let _ = flate2::read::ZlibDecoder::new(&data[..end]).read_to_end(&mut out);
        }
        rest = &data[end..];
    }
    out.iter().map(|&b| b as char).collect()
}

#[test]
fn pdf_keeps_crlf_as_line_break_and_wraps_captions() {
    let mut data = sample_report();
    let long = "Pruefstand3.Antriebsstrang.Getriebe.Lager_B_Seite.Beschleunigung_radial ".repeat(3);
    data.sections[0]
        .plots
        .push(PlotSpec::xy(long, "t", "U", vec![Series::line("a", vec![0.0, 1.0], vec![0.0, 1.0])]));
    let text = pdf_text(&pdf::render(&data, &compose(&data).unwrap()).unwrap());
    assert!(text.contains("(Zeile 1) Tj") && text.contains("(Zeile 2) Tj"));
    let caption: Vec<&str> = text.lines().filter(|l| l.contains("/F3 8.50 Tf") && l.contains("Pruefstand3")).collect();
    assert!(caption.len() >= 2, "{caption:?}");
}

struct TempDir(PathBuf);
impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("suite-report-regressions-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn acceptance_record_is_localized_and_traceable_while_json_reasons_stay_stable() {
    let dir = TempDir::new("acceptance");
    let values = (0..2001).map(|i| if (500..1500).contains(&i) { 12.00004 } else { 0.0 }).collect();
    let dataset = Dataset {
        channels: vec![Channel {
            name: "Strom".into(),
            unit: "A".into(),
            comment: String::new(),
            values,
            x: XAxis::Uniform { dx: 1e-4, x0: 0.0 },
            x_is_time: true,
            x_unit: "s".into(),
            source_x_unit: "s".into(),
            metadata: Default::default(),
        }],
        trigger_time: Some("2026-12-07T10:30:15Z".into()),
        ..Default::default()
    };
    let source = dir.0.join("lauf.json");
    std::fs::write(&source, serde_json::to_vec(&dataset).unwrap()).unwrap();
    let channel = |name: &str| ChannelProfile {
        name: name.into(),
        unit: "A".into(),
        time_window_s: Some([0.01, 0.19]),
        limits: Limits {
            peak_max: Some(12.0),
            ..Default::default()
        },
        ..Default::default()
    };
    let profile = TestProfile {
        name: "Stoß".into(),
        revision: "1".into(),
        channels: vec![channel("Strom"), channel("Fehlt")],
        ..Default::default()
    };
    let report = evaluate(&profile, &source).unwrap();
    let (pdf, json) = (dir.0.join("r.pdf"), dir.0.join("r.json"));
    acceptance_report::write_pdf(&report, &pdf).unwrap();
    acceptance_report::write_json(&report, &json).unwrap();

    let bytes = std::fs::read(&pdf).unwrap();
    let text = pdf_text(&bytes);
    for expected in [
        "12,00004",
        "2026-12-07T10:30:15Z",
        "10000 Hz",
        "Kanal in der Messung nicht gefunden",
        "Breitenpegel: 0,5",
    ] {
        assert!(text.contains(expected), "{expected} missing");
    }
    assert!(!text.contains("12.00004"));
    assert!(bytes.windows(15).any(|w| w == b"/Subtype /Image"), "curve of the evaluated channel missing");

    let json: serde_json::Value = serde_json::from_slice(&std::fs::read(&json).unwrap()).unwrap();
    assert_eq!(json["channels"][1]["reason"], "Channel was not found in the measurement");
    assert_eq!(json["channels"][0]["sample_rate_hz"], 10000.0);
    assert_eq!(json["trigger_time"], "2026-12-07T10:30:15Z");
    let hash = json["recording_sha256"].as_str().unwrap();
    assert!(hash.len() == 64 && text.contains(&hash[..20]));
    assert!(json["channels"][0].get("curve").is_none());
}
