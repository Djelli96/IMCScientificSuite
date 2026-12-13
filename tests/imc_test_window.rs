use std::process::Command;

use scientific_suite::data::{Channel, Dataset, Segment, XAxis};
use serde_json::Value;

fn channel(values: Vec<f64>) -> Channel {
    Channel {
        name: "Current".into(),
        unit: "A".into(),
        comment: String::new(),
        values,
        x: XAxis::Uniform { dx: 0.25, x0: 0.0 },
        x_is_time: true,
        x_unit: "s".into(),
        source_x_unit: "s".into(),
        metadata: Default::default(),
    }
}

fn check_window(channel: Channel, options: &[&str], reason: &str) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("recording.json");
    let recording = Dataset {
        channels: vec![channel],
        ..Default::default()
    };
    std::fs::write(&path, serde_json::to_vec(&recording).unwrap()).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_imc_test"))
        .env("SUITE_LANGUAGE", "de")
        .arg(&path)
        .args(["--channel", "Current", "--peak-max", "25"])
        .args(options)
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(2),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["verdict"], "inconclusive");
    assert_eq!(report["checks"][0]["verdict"], "inconclusive");
    assert!(report["measurement"].is_null());
    assert!(report["reason"].as_str().unwrap().contains(reason), "{report}");
}

#[test]
fn single_channel_nan_cannot_pass_a_peak_limit() {
    check_window(channel(vec![0.0, 20.0, f64::NAN, 0.0]), &[], "nicht endliche Messwerte");
}

#[test]
fn single_channel_partial_recording_cannot_pass_a_peak_limit() {
    check_window(channel(vec![0.0, 20.0, 10.0, 0.0]), &["--window", "0", "10"], "angeforderte Zeitfenster");
}

#[test]
fn inclusive_decimal_endpoint_cannot_hide_a_limit_violation() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("recording.json");
    let mut current = channel(vec![0.0, 1.0, 2.0, 30.0, 0.0]);
    current.x = XAxis::Uniform { dx: 0.1, x0: 0.0 };
    let recording = Dataset {
        channels: vec![current],
        ..Default::default()
    };
    std::fs::write(&path, serde_json::to_vec(&recording).unwrap()).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_imc_test"))
        .arg(&path)
        .args(["--channel", "Current", "--peak-max", "25", "--window", "0", "0.3"])
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(1), "{report}");
    assert_eq!(report["measurement"]["sample_index"], 3);
    assert_eq!(report["checks"][0]["measured"], 30.0);
}

#[test]
fn table_checks_require_a_declared_time_axis_and_respect_its_unit() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("recording.csv");
    for (header, expected_exit) in [("Index", 2), ("Time", 2), ("X [Hz]", 2), ("Time [ms]", 0)] {
        std::fs::write(&path, format!("{header},Current\n0,0\n1,20\n2,0\n")).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_imc_test"))
            .arg(&path)
            .args(["--channel", "Current", "--width-max", "2"])
            .output()
            .unwrap();
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(output.status.code(), Some(expected_exit), "{header}: {report}");
        if expected_exit == 0 {
            assert_eq!(report["measurement"]["width_s"], 0.001);
        } else {
            assert!(report["measurement"].is_null());
            assert_eq!(report["checks"][0]["verdict"], "inconclusive");
        }
    }
}

#[test]
fn single_channel_documented_gap_cannot_pass_a_peak_limit() {
    let mut recording = channel(vec![0.0, 20.0, 10.0, 0.0]);
    recording.x = XAxis::Explicit(vec![0.0, 0.25, 2.0, 2.25]);
    recording.metadata.segments = vec![
        Segment {
            start: 0,
            len: 2,
            x0: 0.0,
            add_time: 0.0,
        },
        Segment {
            start: 2,
            len: 2,
            x0: 2.0,
            add_time: 0.0,
        },
    ];
    check_window(recording, &[], "Aufnahmelücke");
}

#[test]
fn profile_known_failure_outranks_missing_channel_and_exits_one() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("recording.json");
    let profile = temp.path().join("profile.json");
    let recording = Dataset {
        channels: vec![channel(vec![0.0, 30.0, 0.0])],
        ..Default::default()
    };
    std::fs::write(&path, serde_json::to_vec(&recording).unwrap()).unwrap();
    std::fs::write(
        &profile,
        serde_json::to_vec(&serde_json::json!({
            "schema_version": 1,
            "name": "Inrush",
            "revision": "1",
            "channels": [
                {"name": "Missing", "unit": "A", "limits": {"peak_max": 25.0}},
                {"name": "Current", "unit": "A", "limits": {"peak_max": 25.0}}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_imc_test"))
        .arg(&path)
        .arg("--profile")
        .arg(&profile)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{}", String::from_utf8_lossy(&output.stderr));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["verdict"], "fail");
    assert_eq!(report["channels"][0]["verdict"], "inconclusive");
    assert_eq!(report["channels"][1]["verdict"], "fail");
}
