use hdf5::{
    File,
    types::{FixedAscii, VarLenUnicode},
};
use scientific_suite::{
    data::{Channel, ComplexComponent, Dataset, ExactIntegers, SingleValue, XAxis},
    io::{hdf5 as measurement_hdf5, imc3},
};
use std::{
    path::PathBuf,
    process::{Command, Output, Stdio},
    str::FromStr,
    sync::{
        PoisonError, RwLock, RwLockReadGuard,
        atomic::{AtomicU64, Ordering},
    },
};

/// HDF5 opens files without O_CLOEXEC and holds an advisory lock on them. A
/// process started by another test thread meanwhile inherits that descriptor
/// and keeps the lock, so reopening the file fails with EAGAIN. Tests using
/// HDF5 hold the shared side; starting a process takes the exclusive side.
static HDF5_IN_USE: RwLock<()> = RwLock::new(());

fn use_hdf5() -> RwLockReadGuard<'static, ()> {
    HDF5_IN_USE.read().unwrap_or_else(PoisonError::into_inner)
}

/// `Command::output`, but never started while this process has HDF5 files open.
fn guarded_output(command: &mut Command) -> Output {
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let child = {
        let _exclusive = HDF5_IN_USE.write().unwrap_or_else(PoisonError::into_inner);
        command.spawn().unwrap()
    };
    child.wait_with_output().unwrap()
}

fn imc3_metadata(value_type: u32) -> Vec<u8> {
    let mut bytes = b"|imc3,1;|CN1\0Current impulse\0|CM1".to_vec();
    bytes.extend(value_type.to_le_bytes());
    bytes.extend(2.0_f64.to_le_bytes());
    bytes.extend((-1.0_f64).to_le_bytes());
    bytes.extend(1_u16.to_le_bytes());
    bytes.extend(b"A|CC1");
    bytes.extend(0_u32.to_le_bytes());
    bytes.extend(0.25_f64.to_le_bytes());
    bytes.extend(2.0_f64.to_le_bytes());
    bytes.extend(b"ms");
    bytes
}

fn rc5(bytes: &mut Vec<u8>, payload: &[u8]) {
    bytes.extend(b"|RC5");
    bytes.extend(0_u32.to_le_bytes());
    bytes.extend(0_u32.to_le_bytes());
    bytes.extend((payload.len() as u32).to_le_bytes());
    bytes.extend(payload);
}

#[test]
fn imc3_rc5_scaling_and_time_units_and_multiple_chunks() {
    let mut bytes = imc3_metadata(7);
    rc5(&mut bytes, &1.5_f32.to_le_bytes());
    rc5(&mut bytes, &[2.0_f32.to_le_bytes(), (-3.0_f32).to_le_bytes()].concat());
    let (dataset, reports) = imc3::read_bytes(&bytes).unwrap();
    let channel = &dataset.channels[0];
    assert_eq!(channel.name, "Current impulse");
    assert_eq!(channel.unit, "A");
    assert_eq!(channel.values, vec![2.0, 3.0, -7.0]);
    assert_eq!(channel.x, XAxis::Uniform { dx: 0.00025, x0: 0.002 });
    assert_eq!(channel.source_x_unit, "ms");
    assert_eq!(channel.x_unit, "s");
    assert_eq!(channel.metadata.properties["raw_scale"], "2");
    assert_eq!(reports[0].sample_rate_hz, Some(4000.0));
}

#[test]
fn imc3_rc5_payload_marker_bytes_are_samples() {
    let mut bytes = imc3_metadata(7);
    let payload = [b"|CM1".as_slice(), b"|RC5", b"|CN1", b"|RN1"].concat();
    rc5(&mut bytes, &payload);
    let (dataset, _) = imc3::read_bytes(&bytes).unwrap();
    let expected: Vec<f64> = payload
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&sample| f32::from_le_bytes(sample) as f64 * 2.0 - 1.0)
        .collect();
    assert_eq!(dataset.channels[0].values, expected);
}

#[test]
fn imc3_rejects_unknown_dtype_and_truncated_rc5() {
    let mut unknown = imc3_metadata(99);
    rc5(&mut unknown, &1.0_f32.to_le_bytes());
    assert!(imc3::read_bytes(&unknown).unwrap_err().to_string().contains("value type 99"));
    let mut short = imc3_metadata(7);
    rc5(&mut short, &1.0_f32.to_le_bytes());
    short.pop();
    assert!(imc3::read_bytes(&short).unwrap_err().to_string().contains("Truncated IMC3 RC5 payload"));
}

#[test]
fn imc3_rn1_eof_and_ambiguous_second_channel() {
    let mut bytes = imc3_metadata(7);
    bytes.extend(b"|RN1");
    bytes.extend([0.0_f32.to_le_bytes(), 3.0_f32.to_le_bytes()].concat());
    assert_eq!(imc3::read_bytes(&bytes).unwrap().0.channels[0].values, vec![-1.0, 5.0]);
    bytes.extend(b"|CN1second channel");
    assert!(imc3::read_bytes(&bytes).unwrap_err().to_string().contains("Ambiguous"));
}

fn counted_text(bytes: &mut Vec<u8>, text: &str) {
    bytes.extend((text.len() as u16).to_le_bytes());
    bytes.extend(text.as_bytes());
}

fn structured_header(variant: u8) -> Vec<u8> {
    let mut bytes = b"|imc3,1;|CB1".to_vec();
    bytes.extend(37_u32.to_le_bytes());
    bytes.extend(99_u32.to_le_bytes());
    bytes.extend([variant, 0, 0, 0, 0, 0, 0, 0]);
    bytes.extend(1_u16.to_le_bytes());
    bytes.extend(2_u16.to_le_bytes());
    bytes.extend(b"|CL1");
    bytes.extend(65001_u16.to_le_bytes());
    bytes.extend(0_u16.to_le_bytes());
    bytes.extend(b"|CO1");
    counted_text(&mut bytes, "Gerät");
    counted_text(&mut bytes, "");
    bytes
}

fn structured_counts(bytes: &mut Vec<u8>, channels: u32) {
    bytes.extend(b"|CA1");
    for count in [0, channels, channels, 0, 0] {
        bytes.extend(count.to_le_bytes());
    }
}

fn structured_footer(bytes: &mut Vec<u8>, raw_end: usize) {
    bytes.extend(b"|CJ1");
    bytes.extend(37_u32.to_le_bytes());
    bytes.extend((raw_end as u64).to_le_bytes());
    bytes.extend(99_u32.to_le_bytes());
    bytes.extend(32_u32.to_le_bytes());
    bytes.extend(0_u32.to_le_bytes());
    bytes.extend(b"|CE1");
}

fn numeric_component(bytes: &mut Vec<u8>, code: u8, unit: &str, scale: f64, offset: f64) {
    bytes.extend(b"|CM1");
    bytes.extend([code, 0, 0, 0]);
    bytes.extend(scale.to_le_bytes());
    bytes.extend(offset.to_le_bytes());
    counted_text(bytes, unit);
}

fn channel_descriptor(bytes: &mut Vec<u8>, id: u32, name: &str, dtype: u8, raw_and_trigger: Option<(u64, f64)>, x_unit: Option<&str>) {
    bytes.extend(b"|CC1");
    bytes.extend(id.to_le_bytes());
    bytes.extend(0.25_f64.to_le_bytes());
    bytes.extend(1.0_f64.to_le_bytes());
    bytes.extend([0; 8]); // Group and default chunk length.
    bytes.extend([0, 0, if x_unit.is_some() { 2 } else { 1 }, 0]);
    counted_text(bytes, if x_unit.is_some() { "" } else { "ms" });
    numeric_component(bytes, dtype, "V", 2.0, -1.0);
    if let Some(unit) = x_unit {
        numeric_component(bytes, 8, unit, 0.5, 0.0);
    }
    if let Some((raw_bytes, trigger)) = raw_and_trigger {
        bytes.extend(b"|CH1");
        bytes.extend(0_u32.to_le_bytes());
        bytes.extend(trigger.to_le_bytes());
        bytes.extend(raw_bytes.to_le_bytes());
        bytes.extend(raw_bytes.to_le_bytes());
        bytes.extend(0_u64.to_le_bytes());
    }
    bytes.extend(b"|CN1\0");
    counted_text(bytes, name);
    counted_text(bytes, "Name mit |CC1, kein Block");
}

#[test]
fn imc3_structured_bundle_preserves_channel_order_explicit_x_and_calibration() {
    let mut bytes = structured_header(0);
    bytes.extend(b"|RR1|RN1");
    let marker_sample = f32::from_le_bytes(*b"|CC1");
    bytes.extend(marker_sample.to_le_bytes());
    bytes.extend(3_f32.to_le_bytes());
    bytes.extend(4_i16.to_le_bytes());
    bytes.extend((-2_i16).to_le_bytes());
    bytes.extend(4_f64.to_le_bytes());
    bytes.extend(2_f64.to_le_bytes());
    let raw_end = bytes.len();
    bytes.extend(b"|RE1");
    structured_counts(&mut bytes, 2);
    channel_descriptor(&mut bytes, 7, "Drehzahl", 7, Some((8, 1.25)), None);
    channel_descriptor(&mut bytes, 2, "Kennlinie", 4, Some((20, 1.25)), Some("A"));
    structured_footer(&mut bytes, raw_end);

    let (dataset, reports) = imc3::read_bytes(&bytes).unwrap();
    assert_eq!(dataset.metadata.origin, "Gerät");
    assert_eq!(dataset.trigger_time.as_deref(), Some("1980-01-01T00:00:01.250Z"));
    let uniform = &dataset.channels[0];
    assert_eq!(uniform.name, "Drehzahl");
    assert_eq!(uniform.values, [f64::from(marker_sample) * 2.0 - 1.0, 5.0]);
    assert_eq!(uniform.x, XAxis::Uniform { dx: 0.00025, x0: 0.001 });
    let xy = &dataset.channels[1];
    assert_eq!(xy.name, "Kennlinie");
    assert_eq!(xy.values, [7.0, -5.0]);
    assert_eq!(xy.x, XAxis::Explicit(vec![2.0, 1.0]));
    assert_eq!(xy.x_unit, "A");
    assert!(!xy.x_is_time);
    assert_eq!(reports[1].samples, 2);
    let spans = imc3::inspect_blocks(&bytes).unwrap();
    assert_eq!(spans.iter().filter(|(key, _, _)| key == "CC1").count(), 2);
    assert!(spans.iter().any(|(key, offset, length)| key == "RN1" && offset + length == raw_end));

    let mut wrong_offset = bytes;
    let end = wrong_offset.len();
    wrong_offset[end - 24] ^= 1;
    assert!(imc3::read_bytes(&wrong_offset).is_err());
}

#[test]
fn imc3_structured_missing_or_invalid_trigger_keeps_samples_and_different_triggers_warn() {
    for (second_trigger, expected_time, expected_warning) in [
        (0.0, None, None),
        (-1.0, None, Some(["ungültiger Trigger ignoriert", "invalid trigger ignored"])),
        (f64::INFINITY, None, Some(["ungültiger Trigger ignoriert", "invalid trigger ignored"])),
        (2.5, Some("1980-01-01T00:00:02.500Z"), Some(["unterschiedliche Trigger", "different triggers"])),
    ] {
        let mut bytes = structured_header(0);
        bytes.extend(b"|RR1|RN1");
        bytes.extend(2_f32.to_le_bytes());
        bytes.extend(3_f32.to_le_bytes());
        let raw_end = bytes.len();
        bytes.extend(b"|RE1");
        structured_counts(&mut bytes, 2);
        channel_descriptor(&mut bytes, 7, "A", 7, Some((4, 1.25)), None);
        channel_descriptor(&mut bytes, 2, "B", 7, Some((4, second_trigger)), None);
        structured_footer(&mut bytes, raw_end);

        let (dataset, _) = imc3::read_bytes(&bytes).unwrap();
        assert_eq!(dataset.trigger_time, None);
        assert_eq!(dataset.channels[0].metadata.trigger_time.as_deref(), Some("1980-01-01T00:00:01.250Z"));
        assert_eq!(dataset.channels[1].metadata.trigger_time.as_deref(), expected_time);
        assert_eq!(dataset.channels[1].values, [5.0]);
        let warnings = &dataset.metadata.import_warnings;
        if let Some(expected_warning) = expected_warning {
            assert_eq!(warnings.len(), 1);
            assert!(expected_warning.iter().any(|text| warnings[0].contains(*text)));
            assert_eq!(dataset.notes, *warnings);
        } else {
            assert!(warnings.is_empty());
        }
    }
}

#[test]
fn imc3_time_selection_is_relative_to_each_recorded_channel() {
    let mut bytes = structured_header(0);
    bytes.extend(b"|RR1|RN1");
    for sample in [1_f32, 2.0, 3.0, 4.0] {
        bytes.extend(sample.to_le_bytes());
    }
    let raw_end = bytes.len();
    bytes.extend(b"|RE1");
    structured_counts(&mut bytes, 2);
    channel_descriptor(&mut bytes, 7, "A", 7, Some((8, 1.25)), None);
    channel_descriptor(&mut bytes, 2, "B", 7, Some((8, 2.5)), None);
    structured_footer(&mut bytes, raw_end);
    let file = TempHdf5::with_extension("raw");
    std::fs::write(&file.0, bytes).unwrap();
    let (selected, _) = imc3::read_selected_file(&file.0, &[], Some((0.00125, 0.00125))).unwrap();
    assert_eq!(selected.metadata.properties["imc3_selected_time_basis"], "per_channel_relative");
    assert_ne!(selected.channels[0].metadata.trigger_time, selected.channels[1].metadata.trigger_time);
    assert_eq!(selected.channels[0].x_values(), [0.00125]);
    assert_eq!(selected.channels[1].x_values(), [0.00125]);
    assert_eq!(selected.channels[0].values, [3.0]);
    assert_eq!(selected.channels[1].values, [7.0]);
}

#[test]
fn imc3_structured_explicit_time_requires_strict_order() {
    for (last_time, accepted) in [(6_f64, true), (4.0, false), (2.0, false)] {
        let mut bytes = structured_header(0);
        bytes.extend(b"|RR1|RN1");
        bytes.extend(4_i16.to_le_bytes());
        bytes.extend((-2_i16).to_le_bytes());
        bytes.extend(4_f64.to_le_bytes());
        bytes.extend(last_time.to_le_bytes());
        let raw_end = bytes.len();
        bytes.extend(b"|RE1");
        structured_counts(&mut bytes, 1);
        channel_descriptor(&mut bytes, 2, "Zeit", 4, Some((20, 1.25)), Some("s"));
        structured_footer(&mut bytes, raw_end);

        let result = imc3::read_bytes(&bytes);
        if accepted {
            let (dataset, _) = result.unwrap();
            assert_eq!(dataset.channels[0].x, XAxis::Explicit(vec![2.0, 3.0]));
            assert!(dataset.channels[0].x_is_time);
            let file = TempHdf5::with_extension("raw");
            std::fs::write(&file.0, &bytes).unwrap();
            let (selected, _) = imc3::read_selected_file(&file.0, &["Zeit".into()], Some((2.75, 3.0))).unwrap();
            assert_eq!(selected.channels[0].x, XAxis::Explicit(vec![3.0]));
            assert_eq!(selected.channels[0].values, [-5.0]);
        } else {
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("explicit time coordinates must be strictly increasing")
            );
        }
    }
}

#[test]
fn imc3_structured_stream_resolves_channel_ids_and_split_samples() {
    let mut bytes = structured_header(2);
    structured_counts(&mut bytes, 2);
    channel_descriptor(&mut bytes, 3, "A", 4, None, None);
    channel_descriptor(&mut bytes, 1, "B", 7, None, None);
    bytes.extend(b"|RR1|RC5");
    for field in [2_u32, 1, 4, 3, 1] {
        bytes.extend(field.to_le_bytes());
    }
    bytes.extend(2_f32.to_le_bytes());
    bytes.push(0x2c);
    bytes.extend(b"|RC5");
    for field in [1_u32, 3, 1] {
        bytes.extend(field.to_le_bytes());
    }
    bytes.push(0x01); // Signed int16 sample 300; the RC5 boundary splits its bytes.
    let raw_end = bytes.len();
    bytes.extend(b"|RE1|CS1");
    bytes.extend([0; 12]);
    for payload_len in [2_u64, 4] {
        bytes.extend(payload_len.to_le_bytes());
        bytes.extend([0; 24]); // Chunk statistics and empty envelope data.
        bytes.extend(1_u32.to_le_bytes()); // One trigger, not a multi-event channel.
        bytes.extend(0_u32.to_le_bytes());
    }
    structured_footer(&mut bytes, raw_end);
    let (dataset, _) = imc3::read_bytes(&bytes).unwrap();
    assert_eq!(dataset.channels[0].name, "A");
    assert_eq!(dataset.channels[0].values, [599.0]);
    assert_eq!(dataset.channels[1].name, "B");
    assert_eq!(dataset.channels[1].values, [3.0]);

    let file = TempHdf5::with_extension("raw");
    std::fs::write(&file.0, &bytes).unwrap();
    let preview = imc3::preview_file(&file.0).unwrap();
    assert_eq!(preview[0].samples, 1);
    let (selected, _) = imc3::read_selected_file(&file.0, &["A".into()], Some((0.001, 0.001))).unwrap();
    assert_eq!(selected.channels[0].values, [599.0]);
    assert_eq!(selected.channels.len(), 1);

    let first_chunk = imc3::inspect_blocks(&bytes).unwrap().into_iter().find(|(name, _, _)| name == "RC5").unwrap().1;
    bytes[first_chunk + 8] = 9;
    assert!(imc3::read_bytes(&bytes).unwrap_err().to_string().contains("unknown channel 9"));
}

#[test]
fn imc3_selection_includes_decimal_endpoints_on_the_uniform_sample_grid() {
    let mut bytes = structured_header(0);
    bytes.extend(b"|RR1|RN1");
    for sample in 0..7_i16 {
        bytes.extend(sample.to_le_bytes());
    }
    let raw_end = bytes.len();
    bytes.extend(b"|RE1");
    structured_counts(&mut bytes, 1);
    channel_descriptor(&mut bytes, 1, "Signal", 4, Some((14, 1.25)), None);
    structured_footer(&mut bytes, raw_end);
    let file = TempHdf5::with_extension("raw");
    std::fs::write(&file.0, bytes).unwrap();

    // Sample 5 is computed as 0.001 + 5 * 0.00025 = 0.0022500000000000003.
    let (selected, _) = imc3::read_selected_file(&file.0, &[], Some((0.00225, 0.00225))).unwrap();
    assert_eq!(selected.channels[0].values, [9.0]);
    assert_eq!(selected.channels[0].metadata.properties["imc3_source_first_sample"], "5");
    assert!(imc3::read_selected_file(&file.0, &[], Some((0.00224, 0.0022499))).is_err());
}

#[test]
fn imc3_metadata_preview_and_window_do_not_decode_unselected_channels() {
    let mut bytes = structured_header(0);
    bytes.extend(b"|RR1|RN1");
    for sample in [1_f32, 2.0, 3.0, 4.0] {
        bytes.extend(sample.to_le_bytes());
    }
    bytes.extend(4_i16.to_le_bytes());
    bytes.extend(f64::NAN.to_le_bytes());
    let raw_end = bytes.len();
    bytes.extend(b"|RE1");
    structured_counts(&mut bytes, 2);
    channel_descriptor(&mut bytes, 7, "Signal", 7, Some((16, 1.25)), None);
    channel_descriptor(&mut bytes, 2, "Signal", 4, Some((10, 1.25)), Some("s"));
    structured_footer(&mut bytes, raw_end);
    let file = TempHdf5::with_extension("raw");
    std::fs::write(&file.0, &bytes).unwrap();

    let preview = imc3::preview_file(&file.0).unwrap();
    assert_eq!(preview[0].name, "Signal");
    assert_eq!(preview[0].samples, 4);
    assert_eq!(preview[0].sample_rate_hz, Some(4000.0));
    assert_eq!(preview[0].x_start, Some(0.001));
    assert_eq!(preview[1].name, "Signal (2)");
    assert_eq!(preview[1].x_start, None);
    assert_eq!(preview[1].samples, 1);
    assert!(imc3::read_bytes(&bytes).unwrap_err().to_string().contains("non-finite"));
    assert!(imc3::read_selected_file(&file.0, &["Signal (2)".into()], None).is_err());
    assert!(imc3::read_selected_file(&file.0, &["Unknown".into()], None).is_err());
    assert!(imc3::read_selected_file(&file.0, &["Signal".into()], Some((2.0, 3.0))).is_err());

    let (selected, reports) = imc3::read_selected_file(&file.0, &["Signal".into()], Some((0.00125, 0.0015))).unwrap();
    assert_eq!(selected.source, file.0);
    assert_eq!(selected.channels.len(), 1);
    assert_eq!(selected.channels[0].values, [3.0, 5.0]);
    assert_eq!(selected.channels[0].x, XAxis::Uniform { dx: 0.00025, x0: 0.00125 });
    assert_eq!(selected.channels[0].metadata.properties["imc3_source_first_sample"], "1");
    assert_eq!(selected.metadata.properties["imc3_selected_channels"], "[\"Signal\"]");
    let warning = &selected.metadata.import_warnings[0];
    assert!(warning.contains("keine vollständige Aufzeichnung") || warning.contains("not the complete recording"));
    assert_eq!(reports[0].samples, 2);

    let listing = guarded_output(Command::new(env!("CARGO_BIN_EXE_imc-info")).arg(&file.0).args(["--preview", "--json"]));
    assert!(listing.status.success(), "{}", String::from_utf8_lossy(&listing.stderr));
    let listing: serde_json::Value = serde_json::from_slice(&listing.stdout).unwrap();
    assert_eq!(listing["channels"][1]["name"], "Signal (2)");
    let converted = guarded_output(Command::new(env!("CARGO_BIN_EXE_imc_convert")).arg(&file.0).args([
        "--channel",
        "Signal",
        "--time-window",
        "0.00125",
        "0.0015",
        "--list",
    ]));
    assert!(converted.status.success(), "{}", String::from_utf8_lossy(&converted.stderr));
    let converted: serde_json::Value = serde_json::from_slice(&converted.stdout).unwrap();
    assert_eq!(converted[0]["channels"].as_array().unwrap().len(), 1);
    assert_eq!(converted[0]["channels"][0]["samples"], 2);
}

static COUNTER: AtomicU64 = AtomicU64::new(0);
struct TempHdf5(PathBuf);
impl TempHdf5 {
    fn new() -> Self {
        Self::with_extension("h5")
    }

    fn with_extension(extension: &str) -> Self {
        Self(std::env::temp_dir().join(format!(
            "scientific-suite-imc3-hdf5-test-{}-{}.{extension}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        )))
    }
}
impl Drop for TempHdf5 {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn channel() -> Channel {
    Channel {
        name: "Stromstoß / µA".into(),
        unit: "A".into(),
        comment: "Messung mit Metadaten".into(),
        values: vec![1.0, f64::NAN, f64::INFINITY],
        x: XAxis::Explicit(vec![0.0, 0.01, 0.021]),
        x_is_time: true,
        x_unit: "s".into(),
        source_x_unit: "ms".into(),
        metadata: Default::default(),
    }
}

#[test]
fn hdf5_compressed_roundtrip_metadata_nan_complex_and_exact_uint64() {
    let _hdf5 = use_hdf5();
    let path = TempHdf5::new();
    let mut ch = channel();
    ch.metadata.group = 2;
    ch.metadata.trigger_time = Some("2026-12-07T12:00:00Z".into());
    ch.metadata.properties.insert("raw_scale".into(), "0.01".into());
    ch.metadata.complex = Some(ComplexComponent {
        field_type: 4,
        unit: "A".into(),
        values: vec![f64::NEG_INFINITY, 2.0, f64::NAN],
    });
    ch.metadata.exact_integers = Some(ExactIntegers::Unsigned(vec![u64::MAX, 1_u64 << 55, 17]));
    let mut ds = Dataset {
        format: "IMC RAW".into(),
        channels: vec![ch],
        ..Default::default()
    };
    ds.metadata.origin = "Gerät ä".into();
    ds.metadata.single_values.push(SingleValue {
        group: 2,
        name: "Overflow".into(),
        unit: "A".into(),
        value: f64::INFINITY,
        comment: String::new(),
    });
    ds.metadata.properties.insert("author".into(), "Didi".into());
    measurement_hdf5::write_dataset(&ds, &path.0).unwrap();
    let read = measurement_hdf5::read_file(&path.0).unwrap();
    let ch = &read.channels[0];
    assert_eq!(read.metadata.origin, ds.metadata.origin);
    assert_eq!(read.metadata.single_values[0].value, f64::INFINITY);
    assert_eq!(read.metadata.properties, ds.metadata.properties);
    assert_eq!(ch.name, ds.channels[0].name);
    assert!(ch.values[1].is_nan());
    assert_eq!(ch.values[2], f64::INFINITY);
    assert_eq!(ch.x, ds.channels[0].x);
    assert_eq!(ch.metadata.exact_integers, ds.channels[0].metadata.exact_integers);
    assert_eq!(ch.metadata.complex.as_ref().unwrap().values[0], f64::NEG_INFINITY);
    assert!(ch.metadata.complex.as_ref().unwrap().values[2].is_nan());
    let h5 = File::open(&path.0).unwrap();
    assert!(
        h5.dataset("channels/000000/y")
            .unwrap()
            .filters()
            .iter()
            .any(|f| matches!(f, hdf5::filters::Filter::Deflate(6)))
    );
}

fn string_attr(loc: &hdf5::Location, name: &str, value: &str) {
    let value = VarLenUnicode::from_str(value).unwrap();
    loc.new_attr::<VarLenUnicode>().create(name).unwrap().write_scalar(&value).unwrap();
}

#[test]
fn hdf5_reads_hartwich_root_arrays_and_explicit_time() {
    let _hdf5 = use_hdf5();
    let path = TempHdf5::new();
    {
        let file = File::create(&path.0).unwrap();
        string_attr(&file, "format", "converted_from_famos_imc3_raw");
        let values = file.new_dataset_builder().with_data(&[1_f32, 3., 2.]).create("current").unwrap();
        let time = file.new_dataset_builder().with_data(&[10_f64, 10.1, 10.2]).create("current_time").unwrap();
        string_attr(&values, "Yunit", "A");
        string_attr(&values, "Xunit", "ms");
        string_attr(&time, "description", "time axis for current");
        values.new_attr::<f64>().create("raw_scale").unwrap().write_scalar(&0.5).unwrap();
    }
    let ds = measurement_hdf5::read_file(&path.0).unwrap();
    assert_eq!(ds.channels.len(), 1);
    let channel = &ds.channels[0];
    assert_eq!(channel.values, [1.0, 3.0, 2.0]);
    assert_eq!(channel.unit, "A");
    assert!(channel.x_is_time);
    assert_eq!(channel.x_at(0), 0.01);
    assert_eq!(channel.metadata.properties["raw_scale"], "0.5");
}

#[test]
fn hdf5_reads_fixed_ascii_attributes_and_uniform_axis() {
    let _hdf5 = use_hdf5();
    let path = TempHdf5::new();
    {
        let file = File::create(&path.0).unwrap();
        string_attr(&file, "format", "converted_from_famos_imc3_raw");
        let values = file.new_dataset_builder().with_data(&[1_i16, 2]).create("voltage").unwrap();
        values
            .new_attr::<FixedAscii<8>>()
            .create("Xunit")
            .unwrap()
            .write_scalar(&FixedAscii::<8>::from_ascii("us").unwrap())
            .unwrap();
        values.new_attr::<f64>().create("Xdelta").unwrap().write_scalar(&2.0).unwrap();
        values.new_attr::<f64>().create("Xoffset").unwrap().write_scalar(&5.0).unwrap();
    }
    let ds = measurement_hdf5::read_file(&path.0).unwrap();
    assert!((ds.channels[0].x_at(0) - 0.000005).abs() < 1e-18);
    assert!((ds.channels[0].dx().unwrap() - 0.000002).abs() < 1e-18);
    assert_eq!(ds.channels[0].metadata.exact_integers, Some(ExactIntegers::Signed(vec![1, 2])));
}

#[test]
fn hdf5_rejects_unsupported_arbitrary_arrays_and_multidimensional_data() {
    let _hdf5 = use_hdf5();
    let path = TempHdf5::new();
    {
        let file = File::create(&path.0).unwrap();
        file.new_dataset::<f64>().shape([2, 2]).create("image").unwrap();
    }
    assert!(
        measurement_hdf5::read_file(&path.0)
            .unwrap_err()
            .to_string()
            .contains("Unsupported HDF5 layout")
    );
    {
        let file = File::open_rw(&path.0).unwrap();
        string_attr(&file, "format", "converted_from_famos_imc3_raw");
    }
    assert!(measurement_hdf5::read_file(&path.0).unwrap_err().to_string().contains("dimensions"));
}

#[test]
fn hdf5_reads_explicit_channel_groups_with_exact_raw_counts() {
    let _hdf5 = use_hdf5();
    let path = TempHdf5::new();
    {
        let file = File::create(&path.0).unwrap();
        let group = file.create_group("channels").unwrap().create_group("impulse").unwrap();
        string_attr(&group, "Yunit", "A");
        group.new_dataset_builder().with_data(&[0.01_f64, 0.02]).create("value").unwrap();
        group.new_dataset_builder().with_data(&[u64::MAX - 1, u64::MAX]).create("raw").unwrap();
        let time = group.new_dataset_builder().with_data(&[0.0_f64, 1.0]).create("time").unwrap();
        string_attr(&time, "Xunit", "ms");
    }
    let ds = measurement_hdf5::read_file(&path.0).unwrap();
    assert_eq!(
        ds.channels[0].metadata.exact_integers,
        Some(ExactIntegers::Unsigned(vec![u64::MAX - 1, u64::MAX]))
    );
    assert_eq!(ds.channels[0].unit, "A");
    assert_eq!(ds.channels[0].x_at(1), 0.001);
}

#[test]
fn hdf5_invalid_channel_does_not_truncate_existing_destination() {
    let _hdf5 = use_hdf5();
    let path = TempHdf5::new();
    std::fs::write(&path.0, b"existing destination").unwrap();
    let mut channel = channel();
    channel.x = XAxis::Explicit(vec![0.0]);
    let ds = Dataset {
        channels: vec![channel],
        ..Default::default()
    };
    assert!(measurement_hdf5::write_dataset(&ds, &path.0).is_err());
    assert_eq!(std::fs::read(&path.0).unwrap(), b"existing destination");
}
