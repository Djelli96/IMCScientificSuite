use std::{
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::{
        PoisonError, RwLock, RwLockReadGuard,
        atomic::{AtomicU64, Ordering},
    },
};

use scientific_suite::{
    data::{Channel, ComplexComponent, Dataset, ExactIntegers, GroupInfo, NamedText, Segment, SingleValue, XAxis},
    io::{
        export::{self, ExportOptions},
        imc, raw_export,
    },
};

/// HDF5 opens files without O_CLOEXEC and holds an advisory lock on them. A
/// process started by another test thread meanwhile inherits that descriptor,
/// so the lock outlives `H5Fclose` here until the child exits, and reopening
/// the file fails with EAGAIN. Tests using HDF5 in this process therefore hold
/// the shared side; starting a process takes the exclusive side.
static HDF5_IN_USE: RwLock<()> = RwLock::new(());

fn use_hdf5() -> RwLockReadGuard<'static, ()> {
    HDF5_IN_USE.read().unwrap_or_else(PoisonError::into_inner)
}

trait GuardedOutput {
    /// `Command::output`, but never started while this process has HDF5 files open.
    fn guarded_output(&mut self) -> Output;
}

impl GuardedOutput for Command {
    fn guarded_output(&mut self) -> Output {
        self.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let child = {
            let _exclusive = HDF5_IN_USE.write().unwrap_or_else(PoisonError::into_inner);
            self.spawn().unwrap()
        };
        child.wait_with_output().unwrap()
    }
}

struct TempDir(PathBuf);
impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let value = Self(std::env::temp_dir().join(format!(
            "suite-exports-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )));
        std::fs::create_dir(&value.0).unwrap();
        value
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn channel() -> Channel {
    Channel {
        name: "Strom, \"Spitze\"\noben".into(),
        unit: "A".into(),
        comment: "Messung über Shunt".into(),
        values: vec![1.0, 27.5, -2.0],
        x: XAxis::Uniform { dx: 0.000001, x0: -0.000001 },
        x_is_time: true,
        x_unit: "s".into(),
        source_x_unit: "µs".into(),
        metadata: Default::default(),
    }
}
fn dataset() -> Dataset {
    Dataset {
        source: "pulse.raw".into(),
        channels: vec![channel()],
        trigger_time: Some("2026-12-07T10:30:15.250000000Z".into()),
        ..Default::default()
    }
}

#[test]
fn delimited_quotes_names_and_keeps_each_channels_own_axis() {
    let mut ds = dataset();
    let mut second = channel();
    second.name = "slow".into();
    second.values = vec![2.0];
    second.x = XAxis::Uniform { dx: 1.0, x0: 12.0 };
    ds.channels.push(second);
    let mut output = Vec::new();
    export::write_delimited(&ds, &mut output, &ExportOptions::default()).unwrap();
    let output = String::from_utf8(output).unwrap();
    assert!(output.starts_with("\"Strom, \"\"Spitze\"\"\noben: X [s]\",\"Strom, \"\"Spitze\"\"\noben [A]\",slow: X [s],slow [A]\r\n"));
    assert!(output.contains("-0.000001,1,12,2\r\n0,27.5,,\r\n0.000001,-2,,\r\n"));
}

#[test]
fn absolute_timestamps_preserve_microsecond_current_pulses() {
    assert!(
        export::write_delimited(
            &dataset(),
            &mut Vec::new(),
            &ExportOptions {
                absolute_time: true,
                zero_x_offset: true,
                ..Default::default()
            }
        )
        .is_err()
    );
    let mut output = Vec::new();
    export::write_delimited(
        &dataset(),
        &mut output,
        &ExportOptions {
            absolute_time: true,
            ..Default::default()
        },
    )
    .unwrap();
    let output = String::from_utf8(output).unwrap();
    assert!(output.contains("2026-12-07T10:30:15.249999000Z,1"));
    assert!(output.contains("2026-12-07T10:30:15.250000000Z,27.5"));
    let mut ds = dataset();
    ds.trigger_time = None;
    assert!(
        export::write_delimited(
            &ds,
            &mut Vec::new(),
            &ExportOptions {
                absolute_time: true,
                ..Default::default()
            }
        )
        .is_err()
    );
}

#[test]
fn json_preserves_nan_complex_exact_counts_and_metadata() {
    let temp = TempDir::new();
    let path = temp.0.join("roundtrip.json");
    let mut ds = dataset();
    ds.channels[0].values[1] = f64::NAN;
    ds.channels[0].metadata.exact_integers = Some(ExactIntegers::Unsigned(vec![u64::MAX, 1, 0]));
    ds.channels[0].metadata.complex = Some(ComplexComponent {
        field_type: 4,
        unit: "A".into(),
        values: vec![0.0, f64::NAN, 1.0],
    });
    ds.metadata.texts.push(NamedText {
        name: "Bemerkung".into(),
        text: "日本語 – µs".into(),
        ..Default::default()
    });
    export::write_dataset(&ds, &path, &ExportOptions::default()).unwrap();
    let json = std::fs::read_to_string(&path).unwrap();
    assert!(json.contains("18446744073709551615"));
    assert!(json.contains("null"));
    let restored = export::read_json(&path).unwrap();
    assert!(restored.channels[0].values[1].is_nan());
    assert!(restored.channels[0].metadata.complex.as_ref().unwrap().values[1].is_nan());
    assert_eq!(restored.channels[0].metadata.exact_integers, ds.channels[0].metadata.exact_integers);
    assert_eq!(restored.metadata.texts[0].text, "日本語 – µs");
    let listing = export::metadata_json(&restored).to_string();
    assert!(!listing.contains("18446744073709551615"));
    assert!(!listing.contains("\"values\""));
}

#[test]
fn raw_roundtrip_preserves_physical_values_time_metadata_and_unicode() {
    let mut ds = dataset();
    ds.channels[0].name = "Strom, 日本語 µs".into();
    ds.channels[0].metadata.group = 2;
    ds.metadata.groups.insert(
        2,
        GroupInfo {
            name: "Prüfstand".into(),
            comment: "Motor 2".into(),
        },
    );
    ds.metadata.texts.push(NamedText {
        group: 2,
        name: "Aufbau".into(),
        text: "Shunt, 10 mΩ".into(),
        comment: "Kalibriert".into(),
    });
    ds.metadata.single_values.push(SingleValue {
        group: 2,
        name: "Temperatur".into(),
        value: 21.25,
        unit: "°C".into(),
        comment: "Umgebung".into(),
    });
    let bytes = raw_export::encode_dataset(&ds).unwrap();
    let (restored, reports) = imc::read_bytes(&bytes).unwrap();
    assert_eq!(restored.channels[0].name, ds.channels[0].name);
    assert_eq!(restored.channels[0].values, ds.channels[0].values);
    assert_eq!(restored.channels[0].x_values(), ds.channels[0].x_values());
    assert!(!reports[0].scaled);
    assert_eq!(restored.metadata.groups.keys().copied().collect::<Vec<_>>(), [1]);
    assert_eq!(restored.channels[0].metadata.group, 1);
    assert_eq!(restored.metadata.texts[0].group, 1);
    assert_eq!(restored.metadata.single_values[0].group, 1);
    assert_eq!(restored.metadata.groups[&restored.channels[0].metadata.group].comment, "Motor 2");
    assert_eq!(restored.metadata.texts[0].text, "Shunt, 10 mΩ");
    assert_eq!(restored.metadata.single_values[0].value, 21.25);
    assert!(restored.channels[0].metadata.trigger_time.is_some());
}

#[test]
fn raw_roundtrip_retains_complex_and_exact_uint64() {
    let mut ds = dataset();
    let counts = vec![0, (1u64 << 53) + 1, u64::MAX];
    ds.channels[0].values = counts.iter().map(|v| *v as f64).collect();
    ds.channels[0].metadata.exact_integers = Some(ExactIntegers::Unsigned(counts));
    ds.channels[0].metadata.complex = Some(ComplexComponent {
        field_type: 4,
        unit: "A".into(),
        values: vec![1.0, 2.0, -3.0],
    });
    let bytes = raw_export::encode_dataset(&ds).unwrap();
    assert_eq!(imc::parse::parse_structure(&bytes).unwrap().groups[0].cg.unwrap().dimension, 2);
    let (restored, _) = imc::read_bytes(&bytes).unwrap();
    assert_eq!(restored.channels[0].metadata.exact_integers, ds.channels[0].metadata.exact_integers);
    assert_eq!(restored.channels[0].metadata.complex.as_ref().unwrap().values, [1.0, 2.0, -3.0]);
}

#[test]
fn raw_roundtrip_retains_independent_xy_and_acquisition_gaps() {
    let mut ds = dataset();
    ds.channels[0].x = XAxis::Explicit(vec![0.0, 0.002, 0.009]);
    let (restored, _) = imc::read_bytes(&raw_export::encode_dataset(&ds).unwrap()).unwrap();
    assert_eq!(restored.channels[0].x_values(), [0.0, 0.002, 0.009]);
    ds.channels[0].x = XAxis::Explicit(vec![0.0, 0.001, 2.0]);
    ds.channels[0].metadata.segments = vec![
        Segment {
            start: 0,
            len: 2,
            x0: 0.0,
            add_time: 0.0,
        },
        Segment {
            start: 2,
            len: 1,
            x0: 0.0,
            add_time: 2.0,
        },
    ];
    let (restored, _) = imc::read_bytes(&raw_export::encode_dataset(&ds).unwrap()).unwrap();
    assert_eq!(restored.channels[0].x_values(), [0.0, 0.001, 2.0]);
    assert_eq!(restored.channels[0].metadata.segments.len(), 2);
}

#[test]
fn raw_add_time_is_applied_once_and_stale_segments_fail_before_writing() {
    let mut ds = dataset();
    ds.channels[0].metadata.segments = vec![Segment {
        start: 0,
        len: 3,
        x0: -0.000001,
        add_time: 3.5,
    }];
    let (restored, _) = imc::read_bytes(&raw_export::encode_dataset(&ds).unwrap()).unwrap();
    let trigger = restored.channels[0].metadata.trigger_time.as_ref().unwrap();
    assert_eq!(
        chrono::DateTime::parse_from_rfc3339(trigger).unwrap(),
        chrono::DateTime::parse_from_rfc3339(ds.trigger_time.as_ref().unwrap()).unwrap()
    );
    assert_eq!(restored.channels[0].x_values(), ds.channels[0].x_values());
    ds.channels[0].metadata.segments[0].x0 = 5.0;
    assert!(raw_export::encode_dataset(&ds).unwrap_err().to_string().contains("segment metadata"));
}

#[test]
fn combine_keeps_different_trigger_clocks_and_remaps_groups() {
    let mut a = dataset();
    a.source = "left.raw".into();
    a.metadata.groups.insert(
        0,
        GroupInfo {
            name: "Group".into(),
            ..Default::default()
        },
    );
    let mut b = a.clone();
    b.source = "right.raw".into();
    b.trigger_time = Some("2026-12-08T10:30:00Z".into());
    let combined = export::combine_datasets(&[a.clone(), b.clone()]).unwrap();
    assert_eq!(combined.channels[0].name, format!("left: {}", a.channels[0].name));
    assert_ne!(combined.channels[0].metadata.group, combined.channels[1].metadata.group);
    assert_eq!(combined.channels[0].metadata.trigger_time, a.trigger_time);
    assert_eq!(combined.channels[1].metadata.trigger_time, b.trigger_time);
    assert_eq!(combined.channels[0].values, a.channels[0].values);
}

#[test]
fn cli_batch_filters_inputs_lists_metadata_and_protects_existing_files() {
    let temp = TempDir::new();
    let input = temp.0.join("pulse.raw");
    let out = temp.0.join("out");
    raw_export::write_dataset(&dataset(), &input).unwrap();
    let cli = env!("CARGO_BIN_EXE_imc_convert");
    let first = Command::new(cli)
        .args([input.to_str().unwrap(), "--output", out.to_str().unwrap(), "--format", "json"])
        .guarded_output();
    assert!(first.status.success(), "{}", String::from_utf8_lossy(&first.stderr));
    assert!(out.join("pulse.json").exists());
    let second = Command::new(cli)
        .args([input.to_str().unwrap(), "--output", out.to_str().unwrap(), "--format", "json"])
        .guarded_output();
    assert!(!second.status.success());
    let recursive = Command::new(cli)
        .args([
            temp.0.to_str().unwrap(),
            "--recursive",
            "--output",
            out.to_str().unwrap(),
            "--format",
            "json",
            "--overwrite",
        ])
        .guarded_output();
    assert!(recursive.status.success(), "{}", String::from_utf8_lossy(&recursive.stderr));
    let listing = Command::new(cli)
        .args([temp.0.to_str().unwrap(), "--pattern", "*.raw", "--list"])
        .guarded_output();
    assert!(listing.status.success(), "{}", String::from_utf8_lossy(&listing.stderr));
    let parsed: serde_json::Value = serde_json::from_slice(&listing.stdout).unwrap();
    assert_eq!(parsed.as_array().unwrap().len(), 1);
    assert_eq!(parsed[0]["channels"][0]["samples"], 3);
    let original = std::fs::read(&input).unwrap();
    let overwrite = Command::new(cli)
        .args([input.to_str().unwrap(), "--output", temp.0.to_str().unwrap(), "--format", "raw", "--overwrite"])
        .guarded_output();
    assert!(!overwrite.status.success());
    assert_eq!(std::fs::read(&input).unwrap(), original);
}

#[test]
fn per_channel_overwrite_preserves_distinct_case_variants() {
    let temp = TempDir::new();
    let input = temp.0.join("pulse.json");
    let mut ds = dataset();
    ds.channels[0].name = "Current".into();
    let mut second = ds.channels[0].clone();
    second.name = "current".into();
    second.values[1] = 12.0;
    ds.channels.push(second);
    export::write_dataset(&ds, &input, &ExportOptions::default()).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_imc_convert"))
        .arg(&input)
        .args(["--per-channel", "--format", "json", "--overwrite", "--status-json", "--output"])
        .arg(temp.0.join("out"))
        .guarded_output();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let paths = report["outputs"].as_array().unwrap();
    assert_eq!(paths.len(), ds.channels.len());
    for (entry, expected) in paths.iter().zip(&ds.channels) {
        let actual = export::read_json(std::path::Path::new(entry["path"].as_str().unwrap())).unwrap();
        assert_eq!(actual.channels[0].name, expected.name);
        assert_eq!(actual.channels[0].values, expected.values);
    }
}

#[test]
fn cli_batch_status_preserves_partial_success_and_checks_without_outputs() {
    let temp = TempDir::new();
    let broken = temp.0.join("a-broken.json");
    let input = temp.0.join("b-good.json");
    let output_dir = temp.0.join("out");
    std::fs::write(&broken, b"not JSON").unwrap();

    let mut original = dataset();
    original.channels[0].name = "Current".into();
    let mut second = channel();
    second.name = "Speed".into();
    second.values = vec![2.0];
    second.x = XAxis::Explicit(vec![42.0]);
    original.channels.push(second);
    original.notes.push("source note".into());
    export::write_dataset(&original, &input, &ExportOptions::default()).unwrap();

    let mut command = Command::new(env!("CARGO_BIN_EXE_imc_convert"));
    command.args([&broken, &input]).arg("--output").arg(&output_dir).arg("--status-json");
    let checked = command.arg("--check").guarded_output();
    assert!(!checked.status.success());
    assert!(!output_dir.exists());
    let report: serde_json::Value = serde_json::from_slice(&checked.stdout).unwrap();
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["mode"], "check");
    assert_eq!(report["sources"][0]["status"], "failed");
    assert_eq!(report["sources"][1]["status"], "ok");
    assert_eq!(report["sources"][1]["notes"][0], "source note");
    assert!(report["outputs"].as_array().unwrap().is_empty());

    let converted = Command::new(env!("CARGO_BIN_EXE_imc_convert"))
        .args([&broken, &input])
        .arg("--output")
        .arg(&output_dir)
        .args(["--status-json", "--per-channel", "--format", "json"])
        .guarded_output();
    assert!(!converted.status.success());
    let report: serde_json::Value = serde_json::from_slice(&converted.stdout).unwrap();
    assert_eq!(report["mode"], "convert");
    assert_eq!(report["sources"][0]["status"], "failed");
    assert_eq!(report["outputs"].as_array().unwrap().len(), 2);
    assert_eq!(report["outputs"][1]["status"], "ok");
    let exported_path = report["outputs"][1]["path"].as_str().unwrap();
    let exported = export::read_json(std::path::Path::new(exported_path)).unwrap();
    assert_eq!(exported.channels.len(), 1);
    assert_eq!(exported.channels[0].name, "Speed");
    assert_eq!(exported.channels[0].x_at(0), 42.0);
    assert_eq!(exported.channels[0].values, vec![2.0]);
    assert_eq!(exported.trigger_time, original.trigger_time);
    assert_eq!(exported.notes, original.notes);
}

#[test]
fn incomplete_combine_does_not_create_or_overwrite_output() {
    let temp = TempDir::new();
    let broken = temp.0.join("broken.json");
    let good = temp.0.join("good.json");
    let output_dir = temp.0.join("output");
    std::fs::write(&broken, "not JSON").unwrap();
    export::write_dataset(&dataset(), &good, &ExportOptions::default()).unwrap();

    let run = || {
        let output = Command::new(env!("CARGO_BIN_EXE_imc_convert"))
            .args([&broken, &good])
            .args(["--combine", "--overwrite", "--format", "json", "--status-json", "--output"])
            .arg(&output_dir)
            .guarded_output();
        assert!(!output.status.success());
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["sources"][0]["status"], "failed");
        assert_eq!(report["sources"][1]["status"], "ok");
        assert!(report["outputs"].as_array().unwrap().is_empty());
        assert!(report["error"].as_str().unwrap().contains("no combined output"));
    };
    run();
    assert!(!output_dir.exists());

    std::fs::create_dir(&output_dir).unwrap();
    let existing = output_dir.join("combined.json");
    std::fs::write(&existing, "previous complete result").unwrap();
    run();
    assert_eq!(std::fs::read_to_string(existing).unwrap(), "previous complete result");
}

#[test]
fn invalid_delimiter_does_not_replace_existing_conversion() {
    let temp = TempDir::new();
    let input = temp.0.join("recording.json");
    let destination = temp.0.join("recording.csv");
    let previous = b"previous\r\nmeasurement\r\n";
    export::write_dataset(&dataset(), &input, &ExportOptions::default()).unwrap();
    std::fs::write(&destination, previous).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_imc_convert"))
        .arg(&input)
        .args(["--overwrite", "--delimiter", "\"", "--output"])
        .arg(&temp.0)
        .guarded_output();
    assert!(!output.status.success());
    assert_eq!(std::fs::read(destination).unwrap(), previous);
}

#[test]
fn csv_protects_text_headers_but_leaves_negative_numbers_numeric() {
    let mut ds = dataset();
    ds.channels[0].name = "=SUM(A1,A2)".into();
    let mut bytes = Vec::new();
    export::write_delimited(&ds, &mut bytes, &ExportOptions::default()).unwrap();
    let csv = String::from_utf8(bytes).unwrap();
    assert!(csv.lines().next().unwrap().contains("'=SUM(A1,A2)"));
    assert!(csv.lines().last().unwrap().ends_with(",-2"));
}

#[test]
fn cli_help_is_recognized_after_other_arguments() {
    for binary in [env!("CARGO_BIN_EXE_imc_compare_runs"), env!("CARGO_BIN_EXE_imc_studio")] {
        let result = Command::new(binary).args(["unrecognized", "--help"]).guarded_output();
        assert!(result.status.success());
        assert!(!result.stdout.is_empty());
    }
}

#[test]
fn acceptance_tools_follow_the_language_environment_variable() {
    for binary in [env!("CARGO_BIN_EXE_imc_test"), env!("CARGO_BIN_EXE_imc_finalize")] {
        for (language, expected) in [("de", "nicht entscheidbaren"), ("en", "criteria are inconclusive")] {
            let result = Command::new(binary).arg("--help").env("SUITE_LANGUAGE", language).guarded_output();
            let help = String::from_utf8(result.stdout).unwrap();
            assert!(help.contains(expected), "{language}: {help}");
        }
    }
}

#[test]
fn atomic_writer_preserves_existing_file_after_partial_failure() {
    let temp = TempDir::new();
    let destination = temp.0.join("preserve.csv");
    std::fs::write(&destination, "original").unwrap();
    assert!(
        scientific_suite::io::write_atomic(&destination, |temp| {
            assert_eq!(temp.extension(), destination.extension());
            std::fs::write(temp, "partial replacement")?;
            anyhow::bail!("injected export failure");
        })
        .is_err()
    );
    assert_eq!(std::fs::read_to_string(destination).unwrap(), "original");
}

#[test]
fn failed_library_csv_export_preserves_original_and_source_alias_is_rejected() {
    let temp = TempDir::new();
    let path = temp.0.join("original.csv");
    std::fs::write(&path, "original csv").unwrap();
    let invalid = ExportOptions {
        delimiter: '\n',
        ..Default::default()
    };
    assert!(export::write_dataset(&dataset(), &path, &invalid).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "original csv");
    assert!(export::ensure_output_is_not_source(&path, &temp.0.join(".").join("original.csv")).is_err());
}

#[test]
fn inspection_reports_values_and_block_offsets_and_fails_strict_on_warnings() {
    let temp = TempDir::new();
    let input = temp.0.join("pulse.raw");
    let raw = raw_export::encode_dataset(&dataset()).unwrap();
    std::fs::write(&input, &raw).unwrap();
    let inspect = || {
        Command::new(env!("CARGO_BIN_EXE_imc-info"))
            .arg(&input)
            .args(["--strict", "--json", "--keys", "--quality", "--values", "1"])
            .guarded_output()
    };
    let output = inspect();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["status"], "ok");
    assert_eq!(report["format"], "imc2");
    assert_eq!(report["quality"]["source"], report["source"]);
    assert_eq!(report["blocks"][0]["id"], "CF");
    assert_eq!(report["blocks"][0]["byte_offset"], 0);
    assert_eq!(report["channels"][0]["min"], -2.0);
    assert_eq!(report["channels"][0]["max"], 27.5);
    assert_eq!(report["channels"][0]["preview"][0][1], 1.0);

    std::fs::write(&input, [raw.as_slice(), b"trailing bytes"].concat()).unwrap();
    let output = inspect();
    assert_eq!(output.status.code(), Some(3));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["status"], "warning");
    assert_eq!(report["diagnostics"][0]["code"], "import_warning");

    std::fs::write(&input, b"not a measurement").unwrap();
    let output = inspect();
    assert_eq!(output.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["status"], "error");
    assert_eq!(report["diagnostics"][0]["code"], "unsupported_header");
}

#[test]
fn derived_channel_provenance_round_trips_in_suite_exchange_formats() {
    let _hdf5 = use_hdf5();
    let temp = TempDir::new();
    let mut ds = dataset();
    ds.channels[0].name = "current".into();
    let computed = scientific_suite::analysis::calculator::compute(&ds, "[current] * 2", "doubled", "A").unwrap();
    let provenance = computed.metadata.derivation.clone().unwrap();
    assert_eq!(provenance.inputs, ["current"]);
    ds.channels.push(computed);
    for extension in ["json", "h5", "parquet"] {
        let output = temp.0.join(format!("derived.{extension}"));
        export::write_dataset(&ds, &output, &ExportOptions::default()).unwrap();
        let scientific_suite::io::Loaded::Dataset(restored, _) = scientific_suite::io::load(&output).unwrap() else {
            panic!("expected a dataset in {extension}");
        };
        assert_eq!(restored.channels[1].metadata.derivation.as_ref(), Some(&provenance), "{extension}");
    }
}

#[test]
fn nonfinite_derivation_settings_round_trip_in_suite_exchange_formats() {
    use scientific_suite::data::{Derivation, DerivationOperation};

    let _hdf5 = use_hdf5();
    let temp = TempDir::new();
    let mut ds = dataset();
    let mut velocity = channel();
    velocity.name = "Velocity".into();
    velocity.metadata.derivation = Some(Derivation::new(
        vec![ds.channels[0].name.clone()],
        DerivationOperation::Velocity {
            lower_hz: f64::NAN,
            upper_hz: f64::INFINITY,
            sample_rate_hz: f64::NEG_INFINITY,
        },
    ));
    let mut tachometer = channel();
    tachometer.name = "RPM".into();
    tachometer.metadata.derivation = Some(Derivation::new(
        vec![ds.channels[0].name.clone()],
        DerivationOperation::Tachometer {
            pulses_per_revolution: f64::NEG_INFINITY,
            sample_rate_hz: f64::NAN,
        },
    ));
    ds.channels.extend([velocity, tachometer]);
    let listing = export::metadata_json(&ds);
    assert_eq!(listing["channels"][1]["derivation"]["upper_hz"], "Infinity");
    assert_eq!(listing["channels"][2]["derivation"]["pulses_per_revolution"], "-Infinity");
    assert!(listing["channels"][2]["derivation"]["sample_rate_hz"].is_null());

    for extension in ["json", "h5", "parquet"] {
        let output = temp.0.join(format!("nonfinite.{extension}"));
        export::write_dataset(&ds, &output, &ExportOptions::default()).unwrap();
        let scientific_suite::io::Loaded::Dataset(restored, _) = scientific_suite::io::load(&output).unwrap() else {
            panic!("expected a dataset in {extension}");
        };
        for (original, restored) in ds.channels.iter().zip(restored.channels) {
            assert_eq!(
                serde_json::to_value(&original.metadata.derivation).unwrap(),
                serde_json::to_value(&restored.metadata.derivation).unwrap(),
                "{extension}",
            );
        }
    }
}
#[test]
fn acceptance_cli_distinguishes_limit_failure_from_an_unreliable_import() {
    let temp = TempDir::new();
    let input = temp.0.join("acceptance.raw");
    let mut ds = dataset();
    ds.channels[0].name = "Current".into();
    let raw = raw_export::encode_dataset(&ds).unwrap();
    let run = |limit: &str, accept_warnings: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_imc_test"));
        command.arg(&input).args(["--channel", "Current", "--expect-unit", "A", "--peak-max", limit]);
        if accept_warnings {
            command.arg("--allow-import-warnings");
        }
        let output = command.guarded_output();
        let report: serde_json::Value =
            serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&output.stderr)));
        (output.status.code(), report)
    };

    std::fs::write(&input, &raw).unwrap();
    let (exit, report) = run("30", false);
    assert_eq!(exit, Some(0), "{report}");
    assert_eq!(report["verdict"], "pass");
    assert_eq!(report["measurement"]["signed_peak"], 27.5);
    assert!(!report["import_notes"].as_array().unwrap().is_empty());
    assert!(report["import_warnings"].as_array().unwrap().is_empty());
    let (exit, report) = run("20", false);
    assert_eq!(exit, Some(1), "{report}");
    assert_eq!(report["verdict"], "fail");

    std::fs::write(&input, [raw.as_slice(), b"trailing bytes"].concat()).unwrap();
    let (exit, report) = run("30", false);
    assert_eq!(exit, Some(2), "{report}");
    assert_eq!(report["verdict"], "inconclusive");
    assert!(!report["import_warnings"].as_array().unwrap().is_empty());
    assert_eq!(run("30", true).0, Some(0));
}

#[test]
fn profile_cli_and_studio_handoff_report_all_required_channels() {
    let temp = TempDir::new();
    let input = temp.0.join("trial.raw");
    let profile = temp.0.join("test-profile.json");
    let pdf = temp.0.join("test-report.pdf");
    let mut ds = dataset();
    ds.channels[0].name = "Current".into();
    let mut voltage = ds.channels[0].clone();
    voltage.name = "Supply".into();
    voltage.unit = "V".into();
    voltage.values = vec![24.0, 21.0, 24.0];
    ds.channels.push(voltage);
    raw_export::write_dataset(&ds, &input).unwrap();
    std::fs::write(
        &profile,
        serde_json::to_vec(&serde_json::json!({
            "schema_version": 1,
            "name": "Inrush",
            "revision": "1",
            "channels": [
                {"name": "Current", "unit": "A", "limits": {"peak_max": 30.0}},
                {"name": "Supply", "unit": "V", "limits": {"voltage_min_v": 22.0}}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_imc_test"))
            .arg(&input)
            .arg("--profile")
            .arg(&profile)
            .arg("--pdf")
            .arg(&pdf)
            .guarded_output()
    };
    let output = run();
    assert_eq!(output.status.code(), Some(1), "{}", String::from_utf8_lossy(&output.stderr));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["verdict"], "fail");
    assert_eq!(report["profile"]["revision"], "1");
    assert_eq!(report["channels"][0]["verdict"], "pass");
    assert_eq!(report["channels"][1]["checks"][0]["metric"], "minimum_voltage");
    assert_eq!(report["channels"][1]["checks"][0]["measured"], 21.0);
    let original = std::fs::read(&pdf).unwrap();
    assert!(original.starts_with(b"%PDF-"));
    assert_eq!(run().status.code(), Some(3));
    assert_eq!(std::fs::read(&pdf).unwrap(), original);

    let runs = temp.0.join("runs");
    let handoff = || {
        Command::new(env!("CARGO_BIN_EXE_imc_finalize"))
            .arg("--folder")
            .arg(&temp.0)
            .args(["--measurement", "trial.raw", "--run-id", "trial-001"])
            .arg("--profile")
            .arg(&profile)
            .arg("--output")
            .arg(&runs)
            .guarded_output()
    };
    let output = handoff();
    assert_eq!(output.status.code(), Some(1), "{}", String::from_utf8_lossy(&output.stderr));
    let first: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(first["state"], "finalized");
    let published = runs.join("trial-001");
    let recorded: serde_json::Value = serde_json::from_slice(&std::fs::read(published.join("report.json")).unwrap()).unwrap();
    assert_eq!(recorded["verdict"], report["verdict"]);
    assert_eq!(recorded["run"]["id"], "trial-001");
    assert_eq!(recorded["run"]["recording_sha256"].as_str().unwrap().len(), 64);
    assert!(std::fs::read(published.join("report.pdf")).unwrap().starts_with(b"%PDF-"));
    let retry = handoff();
    assert_eq!(retry.status.code(), Some(1));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&retry.stdout).unwrap()["state"],
        "already_finalized"
    );

    let reference = temp.0.join("reference.json");
    std::fs::write(&reference, serde_json::to_vec(&report).unwrap()).unwrap();
    let comparison = Command::new(env!("CARGO_BIN_EXE_imc_compare_runs"))
        .arg(&reference)
        .arg(published.join("report.json"))
        .guarded_output();
    assert!(comparison.status.success(), "{}", String::from_utf8_lossy(&comparison.stderr));
    let comparison: serde_json::Value = serde_json::from_slice(&comparison.stdout).unwrap();
    assert_eq!(comparison["reference"]["verdict"], "fail");
    assert_eq!(comparison["candidates"][0]["verdict"], "fail");
    assert_eq!(comparison["criteria"][0]["delta_summary"]["mean"], 0.0);
    assert_eq!(comparison["criteria"][1]["delta_summary"]["maximum"], 0.0);
}

#[test]
fn single_channel_and_profile_checks_agree_on_verdict_and_measurements() {
    let temp = TempDir::new();
    let input = temp.0.join("recording.json");
    let profile = temp.0.join("profile.json");
    let run = |arguments: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_imc_test")).arg(&input).args(arguments).guarded_output();
        let report: serde_json::Value =
            serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&output.stderr)));
        (output.status.code(), report)
    };
    let pulse = vec![0.0, 20.0, 0.0, 0.0];
    let cases = [
        ("pass", pulse.clone(), Some(25.0), Some(1.0), "positive", 0),
        ("peak too high", pulse.clone(), Some(10.0), Some(1.0), "positive", 1),
        ("pulse too wide", pulse.clone(), None, Some(1e-9), "absolute", 1),
        ("missing flank", vec![0.0, 20.0, 20.0, 20.0], Some(25.0), Some(1.0), "positive", 2),
        (
            "failure outranks missing flank",
            vec![0.0, 20.0, 20.0, 20.0],
            Some(10.0),
            Some(1.0),
            "positive",
            1,
        ),
        ("negative pulse", vec![0.0, -20.0, 0.0, 0.0], Some(25.0), Some(1.0), "negative", 0),
        ("flat baseline", vec![0.0; 4], Some(25.0), None, "positive", 0),
        ("missing sample", vec![0.0, 20.0, f64::NAN, 0.0], Some(25.0), None, "positive", 2),
    ];
    for (case, values, peak_max, width_max, polarity, expected_exit) in cases {
        let mut ds = dataset();
        ds.channels[0].name = "Current".into();
        ds.channels[0].values = values;
        export::write_dataset(&ds, &input, &ExportOptions::default()).unwrap();
        let limits = serde_json::json!({"peak_max": peak_max, "width_max_s": width_max});
        let settings = serde_json::json!({
            "schema_version": 1, "name": "Parity", "revision": "1",
            "channels": [{"name": "Current", "unit": "A", "polarity": polarity, "limits": limits}]
        });
        std::fs::write(&profile, serde_json::to_vec(&settings).unwrap()).unwrap();

        let mut arguments = vec!["--channel".to_string(), "Current".into(), "--polarity".into(), polarity.into()];
        for (flag, limit) in [("--peak-max", peak_max), ("--width-max", width_max)] {
            arguments.extend(limit.map(|limit| [flag.to_string(), limit.to_string()]).into_iter().flatten());
        }
        let (single_exit, single) = run(&arguments.iter().map(String::as_str).collect::<Vec<_>>());
        let (profile_exit, profile_report) = run(&["--profile", profile.to_str().unwrap()]);
        let channel = &profile_report["channels"][0];
        assert_eq!(single_exit, Some(expected_exit), "{case}: {single}");
        assert_eq!(profile_exit, Some(expected_exit), "{case}: {profile_report}");
        assert_eq!(single["checks"], channel["checks"], "{case}");
        for field in ["sample_index", "signed_peak", "peak_excursion", "width_s"] {
            assert_eq!(single["measurement"][field], channel["measured"][field], "{case}: {field}");
        }
    }
}
