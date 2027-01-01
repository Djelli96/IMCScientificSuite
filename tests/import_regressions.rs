//! Recordings and tables that used to be imported with wrong or missing values.
use std::{io::Write, path::Path, process::Command};

use scientific_suite::{
    data::{Channel, Dataset, XAxis},
    io::{
        self, Loaded,
        export::{self, ExportOptions},
        imc,
    },
};

fn key(name: &str, version: u32, content: &[u8]) -> Vec<u8> {
    let mut out = format!("|{name},{version},{},", content.len()).into_bytes();
    out.extend_from_slice(content);
    out.extend_from_slice(b";\r\n");
    out
}

/// A complete IMC2 file with one int16 channel at 1 kHz around the given keys.
fn recording(name: &str, group: i64, nt: Vec<u8>, extra: Vec<u8>, bytes: usize, cs: Vec<u8>) -> Vec<u8> {
    [
        key("CF", 2, b"1"),
        key("CK", 1, b"1,1"),
        key("CB", 1, format!("{group},{},G{name},0,", name.len() + 1).as_bytes()),
        key("CG", 1, b"1,1,1"),
        key("CD", 1, b"0.001,1,1,s,0,0,0"),
        nt,
        key("CC", 1, b"1,1"),
        key("CP", 1, b"1,2,4,16,0,0,1,0"),
        key("Cb", 1, format!("1,0,1,1,0,{bytes},0,{bytes},1,0,0,").as_bytes()),
        key("CR", 1, b"1,1,0,1,1,V"),
        key("CN", 1, format!("{group},0,0,{},{name},0,", name.len()).as_bytes()),
        extra,
        cs,
    ]
    .concat()
}

fn nt1() -> Vec<u8> {
    key("NT", 1, b"1,7,2026,12,0,0")
}

fn samples(values: &[i16]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn cs1(values: &[i16]) -> Vec<u8> {
    key("CS", 1, &[b"1,".as_slice(), &samples(values)].concat())
}

fn zlib(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

fn cs2(compression: i64, payload: &[u8]) -> Vec<u8> {
    key("CS", 2, &[format!("1,{compression},{},", payload.len()).as_bytes(), payload].concat())
}

fn read(bytes: &[u8]) -> Dataset {
    imc::read_bytes(bytes).unwrap().0
}

fn error(bytes: &[u8]) -> String {
    match imc::read_bytes(bytes) {
        Ok(_) => panic!("import must fail"),
        Err(error) => format!("{error:#}"),
    }
}

fn convert() -> Command {
    Command::new(env!("CARGO_BIN_EXE_imc_convert"))
}

fn table(path: &Path) -> Dataset {
    match io::load(path).unwrap() {
        Loaded::Table(table) => table.to_dataset(&table.suggest_config()).unwrap(),
        Loaded::Dataset(..) => panic!("expected a table"),
    }
}

#[test]
fn cs_version_2_is_parsed_and_decompressed() {
    let values = [1, 2, 3, 300];
    let raw = samples(&values);
    for cs in [cs1(&values), cs2(0, &raw), cs2(1, &zlib(&raw))] {
        let ds = read(&recording("a", 1, nt1(), vec![], raw.len(), cs));
        assert_eq!(ds.channels[0].values, [1.0, 2.0, 3.0, 300.0]);
        assert!(ds.metadata.import_warnings.is_empty());
    }
    let file = |cs| recording("a", 1, nt1(), vec![], raw.len(), cs);
    assert!(error(&file(cs2(7, &raw))).contains("ompression 7"));
    assert!(error(&file(key("CS", 3, &[b"1,".as_slice(), &raw].concat()))).contains("CS-Version 3"));
    let mut damaged = zlib(&raw);
    let last = damaged.len() - 1;
    damaged[last] ^= 0xff;
    assert!(error(&file(cs2(1, &damaged))).contains("ZLIB"));
}

#[test]
fn decompression_stops_at_the_addressed_bytes() {
    // 64 MiB of zeros behind a buffer that needs only four bytes.
    let bomb = zlib(&vec![0; 64 << 20]);
    let file = imc::parse::parse_structure(&recording("a", 1, nt1(), vec![], 4, cs2(1, &bomb))).unwrap();
    assert_eq!(file.inflated[0].len(), 5);
}

#[test]
fn nt_version_2_applies_its_time_zone_and_version_1_is_noted() {
    let trigger = |nt| {
        let ds = read(&recording("a", 1, nt, vec![], 4, cs1(&[1, 2])));
        let noted = ds.notes.iter().any(|note| note.contains("Zeitzone"));
        assert!(ds.metadata.import_warnings.is_empty(), "{:?}", ds.metadata.import_warnings);
        (ds.channels[0].metadata.trigger_time.clone().unwrap(), noted)
    };
    assert_eq!(trigger(nt1()), ("2026-07-01T12:00:00Z".into(), true));
    assert_eq!(trigger(key("NT", 2, b"1,7,2026,12,0,0,120,2")), ("2026-07-01T10:00:00Z".into(), false));
    assert_eq!(trigger(key("NT", 2, b"1,7,2026,23,0,0.5,-300,1")), ("2026-07-02T04:00:00.500Z".into(), false));
}

#[test]
fn event_channels_are_skipped_and_not_joined_into_one_signal() {
    let event = key("Cv", 1, b"1,0,1,0,2,1,3,0,0");
    let only = recording("burst", 1, nt1(), event.clone(), 4, cs1(&[1, 2]));
    let message = error(&only);
    assert!(message.contains("burst") && message.contains("Ereigniskanal"), "{message}");

    // A regular channel in the same file is still imported.
    let mixed = [
        recording("burst", 1, nt1(), event, 4, vec![]),
        recording("steady", 1, nt1(), vec![], 4, cs1(&[1, 2])).split_off(key("CF", 2, b"1").len() + key("CK", 1, b"1,1").len()),
    ]
    .concat();
    let ds = read(&mixed);
    assert_eq!(ds.channel_names(), ["steady"]);
    assert!(ds.metadata.import_warnings.iter().any(|w| w.contains("burst")));
}

#[test]
fn concatenated_recordings_keep_their_own_buffers_and_groups() {
    let mut big_endian = recording("c", 1, nt1(), vec![], 4, key("CS", 1, b"1,\x01\x00\x00\x02"));
    big_endian[8] = b'2';
    assert!(big_endian.starts_with(b"|CF,2,1,2;"));
    let file = [
        recording("a", 1, nt1(), vec![], 4, cs1(&[1, 2])),
        recording("b", 1, nt1(), vec![], 4, cs1(&[100, 101])),
        big_endian,
    ]
    .concat();
    let ds = read(&file);
    let values: Vec<_> = ds.channels.iter().map(|c| c.values.clone()).collect();
    assert_eq!(values, [[1.0, 2.0], [100.0, 101.0], [256.0, 2.0]]);
    for channel in &ds.channels {
        assert_eq!(ds.metadata.groups[&channel.metadata.group].name, format!("G{}", channel.name));
    }

    // The CF key of the second part is lost: the block order still decides.
    let mut second = recording("b", 1, nt1(), vec![], 4, cs1(&[100, 101]));
    second.drain(..key("CF", 2, b"1").len());
    let ds = read(&[recording("a", 1, nt1(), vec![], 4, cs1(&[1, 2])), second].concat());
    assert_eq!(ds.channels[0].values, [1.0, 2.0]);
    assert_eq!(ds.channels[1].values, [100.0, 101.0]);
    assert!(ds.metadata.import_warnings.iter().any(|w| w.contains("mehrfach")));
}

#[test]
fn repeated_buffer_descriptors_cannot_exhaust_memory() {
    let data = vec![0i16; 100_000];
    let descriptor = "1,1,0,200000,0,200000,0,0,0,,";
    let cb = key("Cb", 1, format!("4000,0,{}", descriptor.repeat(4000)).as_bytes());
    let file = recording("a", 1, nt1(), cb, 200_000, cs1(&data));
    assert!(error(&file).contains("zu oft"));
}

fn channel(name: &str, dx: f64, samples: usize) -> Channel {
    Channel {
        name: name.into(),
        unit: "V".into(),
        comment: String::new(),
        values: (0..samples).map(|i| i as f64).collect(),
        x: XAxis::Uniform { dx, x0: 0.0 },
        x_is_time: true,
        x_unit: "s".into(),
        source_x_unit: "s".into(),
        metadata: Default::default(),
    }
}

#[test]
fn own_multi_rate_exports_keep_every_time_axis() {
    let directory = tempfile::tempdir().unwrap();
    let ds = Dataset {
        channels: vec![channel("slow", 1.0, 5), channel("fast", 0.1, 8), channel("mid", 0.5, 3)],
        ..Default::default()
    };
    for extension in ["csv", "tsv", "xlsx"] {
        let path = directory.path().join(format!("rates.{extension}"));
        export::write_dataset(&ds, &path, &ExportOptions::default()).unwrap();
        let restored = table(&path);
        assert_eq!(restored.channel_names(), ["slow [V]", "fast [V]", "mid [V]"], "{extension}");
        for (actual, expected) in restored.channels.iter().zip(&ds.channels) {
            assert_eq!(actual.values, expected.values, "{extension}");
            assert!((actual.dx().unwrap() - expected.dx().unwrap()).abs() < 1e-12, "{extension}");
        }
        assert!(restored.metadata.import_warnings.is_empty(), "{:?}", restored.metadata.import_warnings);
    }
}

fn workbook(path: &Path, sheets: &[(&str, &str, std::ops::Range<u32>)]) {
    let mut workbook = rust_xlsxwriter::Workbook::new();
    for (name, signal, rows) in sheets {
        let sheet = workbook.add_worksheet();
        sheet.set_name(*name).unwrap();
        sheet.write_string(0, 0, "Zeit [s]").unwrap();
        sheet.write_string(0, 1, *signal).unwrap();
        for (row, i) in rows.clone().enumerate() {
            sheet.write_number(row as u32 + 1, 0, f64::from(i)).unwrap();
            sheet.write_number(row as u32 + 1, 1, f64::from(i * 10)).unwrap();
        }
    }
    workbook.save(path).unwrap();
}

#[test]
fn excel_continuation_sheets_are_joined_and_other_data_sheets_reported() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("long.xlsx");
    workbook(
        &path,
        &[
            ("Messdaten", "U [V]", 0..4),
            ("Messdaten (2)", "U [V]", 4..8),
            ("Messdaten (3)", "U [V]", 8..10),
        ],
    );
    let ds = table(&path);
    assert_eq!(ds.channels[0].values, (0..10).map(|i| f64::from(i * 10)).collect::<Vec<_>>());
    assert!(ds.metadata.import_warnings.is_empty());

    workbook(
        &path,
        &[("Messdaten", "U [V]", 0..4), ("Messdaten (2)", "I [A]", 4..8), ("Andere", "U [V]", 0..4)],
    );
    let ds = table(&path);
    assert_eq!(ds.channels[0].len(), 4);
    let warnings = &ds.metadata.import_warnings;
    assert!(
        warnings.len() == 1 && warnings[0].contains("'Messdaten (2)'") && warnings[0].contains("'Andere'"),
        "{warnings:?}"
    );
}

#[cfg(unix)]
#[test]
fn atomic_writes_use_normal_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().unwrap();
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let reference = directory.path().join("reference");
    std::fs::File::create(&reference).unwrap();
    let path = directory.path().join("new.json");
    let write = || export::write_dataset(&Dataset::default(), &path, &ExportOptions::default()).unwrap();
    write();
    assert_eq!(mode(&path), mode(&reference));
    for existing in [0o640, 0o600] {
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(existing)).unwrap();
        write();
        assert_eq!(mode(&path), existing);
    }
}

#[test]
fn convert_names_outputs_after_inputs_and_reports_assumptions() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out");
    let json = directory.path().join("renamed.json");
    let ds = Dataset {
        source: "original.raw".into(),
        channels: vec![channel("U", 0.001, 4)],
        ..Default::default()
    };
    export::write_dataset(&ds, &json, &ExportOptions::default()).unwrap();
    let csv = directory.path().join("untimed.csv");
    std::fs::write(&csv, "U [V];I [A]\n1,5;3\n2,5;2\nOVL;1\n").unwrap();

    let run = |rate: &[&str]| {
        let output = convert()
            .args([&json, &csv])
            .args(["--format", "json", "--overwrite", "--output"])
            .arg(&out)
            .args(rate)
            .output()
            .unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{stderr}");
        let ds = export::read_json(&out.join("untimed.json")).unwrap();
        (stderr, ds.channels[1].sample_rate().unwrap())
    };
    let (stderr, rate) = run(&[]);
    assert!(out.join("renamed.json").exists() && !out.join("original.json").exists());
    assert!(stderr.contains("--rate HZ") && stderr.contains("1000 Hz"), "{stderr}");
    assert!(stderr.contains("'U [V]': 1 Zelle(n)"), "{stderr}");
    assert!((rate - 1000.0).abs() < 1e-9);
    let (stderr, rate) = run(&["--rate", "50"]);
    assert!(!stderr.contains("--rate HZ"), "{stderr}");
    assert!((rate - 50.0).abs() < 1e-9);
    assert!(!convert().arg(&csv).args(["--rate", "0"]).output().unwrap().status.success());
}
