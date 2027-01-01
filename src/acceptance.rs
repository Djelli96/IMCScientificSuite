//! Repeatable, offline acceptance checks on fully recorded measurement files.

use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::{BufReader, Read, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    APP_VERSION,
    analysis::{
        pulse::{self, PeakMode, PulseOptions},
        quantity::{Quantity, classify},
    },
    data::{Channel, Dataset, XAxis},
    dsp::decimate_minmax,
    io::{self, Loaded, export},
};

const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestProfile {
    pub schema_version: u32,
    pub name: String,
    pub revision: String,
    pub channels: Vec<ChannelProfile>,
    #[serde(default)]
    pub allow_import_warnings: bool,
}

impl Default for TestProfile {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            name: String::new(),
            revision: String::new(),
            channels: Vec::new(),
            allow_import_warnings: false,
        }
    }
}

impl TestProfile {
    pub fn read(path: &Path) -> Result<Self> {
        let file = File::open(path).with_context(|| format!("Cannot open test profile '{}'", path.display()))?;
        let profile: Self = serde_json::from_reader(BufReader::new(file)).with_context(|| format!("Invalid test profile '{}'", path.display()))?;
        profile.validate()?;
        Ok(profile)
    }

    /// Save a new profile revision without overwriting an existing file.
    pub fn write(&self, path: &Path) -> Result<()> {
        self.validate()?;
        let mut bytes = serde_json::to_vec_pretty(self)?;
        bytes.push(b'\n');
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .with_context(|| format!("Cannot create test profile '{}'", path.display()))?;
        let result = file.write_all(&bytes).and_then(|()| file.sync_all());
        drop(file);
        if result.is_err() {
            let _ = fs::remove_file(path);
        }
        result.with_context(|| format!("Cannot write test profile '{}'", path.display()))
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.schema_version == SCHEMA_VERSION,
            "Unsupported test profile schema version {}",
            self.schema_version
        );
        ensure!(!self.name.trim().is_empty(), "A profile name is required");
        ensure!(!self.revision.trim().is_empty(), "A profile revision is required");
        ensure!(!self.channels.is_empty(), "A profile must contain at least one channel");
        let mut names = BTreeSet::new();
        for channel in &self.channels {
            ensure!(!channel.name.trim().is_empty(), "Each profile channel needs an exact channel name");
            ensure!(names.insert(channel.name.as_str()), "Duplicate profile channel '{}'", channel.name);
            channel.validate().with_context(|| format!("Invalid settings for channel '{}'", channel.name))?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChannelProfile {
    pub name: String,
    /// Expected unit as written in the input; use an empty unit for a unitless channel.
    pub unit: String,
    #[serde(default)]
    pub time_window_s: Option<[f64; 2]>,
    #[serde(default)]
    pub polarity: Polarity,
    #[serde(default)]
    pub baseline: f64,
    #[serde(default = "default_width_fraction")]
    pub width_fraction: f64,
    pub limits: Limits,
}

fn default_width_fraction() -> f64 {
    PulseOptions::default().fraction
}

impl Default for ChannelProfile {
    fn default() -> Self {
        Self {
            name: String::new(),
            unit: String::new(),
            time_window_s: None,
            polarity: Polarity::default(),
            baseline: 0.0,
            width_fraction: default_width_fraction(),
            limits: Limits::default(),
        }
    }
}

impl ChannelProfile {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.time_window_s
                .is_none_or(|[start, end]| start.is_finite() && end.is_finite() && start <= end),
            "Time window must be finite and ordered"
        );
        ensure!(self.baseline.is_finite(), "Baseline must be finite");
        ensure!(
            self.width_fraction > 0.0 && self.width_fraction < 1.0,
            "Width fraction must lie between 0 and 1"
        );
        let limits = &self.limits;
        let pulse_limits = limits.pulse_limits();
        ensure!(
            pulse_limits.iter().any(Option::is_some) || limits.voltage_min_v.is_some(),
            "Specify at least one limit"
        );
        ensure!(
            pulse_limits.into_iter().flatten().all(|value| value.is_finite() && value >= 0.0),
            "Pulse limits must be finite and nonnegative"
        );
        ensure!(
            limits.peak_min.zip(limits.peak_max).is_none_or(|(min, max)| min <= max),
            "Minimum peak must not exceed maximum peak"
        );
        let quantity = classify(&self.unit).0;
        ensure!(
            limits.charge_abs_max_c.is_none() && limits.i2t_max_a2s.is_none() || quantity == Quantity::Current,
            "Charge and I²t limits require a current unit"
        );
        ensure!(
            limits.voltage_min_v.is_none_or(|value| value.is_finite() && quantity == Quantity::Voltage),
            "A minimum-voltage limit must be finite and requires a voltage unit"
        );
        Ok(())
    }

    fn pulse_options(&self) -> PulseOptions {
        PulseOptions {
            range: self.time_window_s.map(|[start, end]| (start, end)),
            mode: match self.polarity {
                Polarity::Absolute => PeakMode::Absolute,
                Polarity::Positive => PeakMode::Positive,
                Polarity::Negative => PeakMode::Negative,
            },
            baseline: self.baseline,
            fraction: self.width_fraction,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Polarity {
    #[default]
    Absolute,
    Positive,
    Negative,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    /// Offset from baseline, in the channel's own physical unit.
    pub peak_min: Option<f64>,
    pub peak_max: Option<f64>,
    pub width_max_s: Option<f64>,
    pub charge_abs_max_c: Option<f64>,
    pub i2t_max_a2s: Option<f64>,
    /// Absolute minimum voltage (not relative to baseline).
    pub voltage_min_v: Option<f64>,
}

impl Limits {
    fn pulse_limits(&self) -> [Option<f64>; 5] {
        [self.peak_min, self.peak_max, self.width_max_s, self.charge_abs_max_c, self.i2t_max_a2s]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Pass,
    Fail,
    Inconclusive,
}

#[derive(Clone, Debug, Serialize)]
pub struct TestReport {
    pub schema_version: u32,
    pub suite_version: String,
    pub profile: TestProfile,
    pub source: PathBuf,
    pub verdict: Verdict,
    pub channels: Vec<ChannelResult>,
    pub import_notes: Vec<String>,
    pub import_warnings: Vec<String>,
    pub reason: Option<String>,
    /// Trigger or start time as stored in the recording.
    pub trigger_time: Option<String>,
    /// Fingerprint of the evaluated file; absent if it could not be read.
    pub recording_sha256: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ChannelResult {
    pub name: String,
    pub expected_unit: String,
    pub unit: Option<String>,
    pub measured: Option<Observation>,
    pub checks: Vec<LimitCheck>,
    pub verdict: Verdict,
    pub reason: Option<String>,
    pub sample_rate_hz: Option<f64>,
    pub samples: Option<usize>,
    /// Evaluated signal for the printed report; not part of the JSON record.
    #[serde(skip)]
    pub curve: Option<Curve>,
}

/// Peak-preserving excerpts of the evaluated channel, in recorded units.
#[derive(Clone, Debug)]
pub struct Curve {
    /// Recorded samples in and next to the evaluated time window.
    pub overview: (Vec<f64>, Vec<f64>),
    /// The pulse alone if it is too narrow to see in the overview.
    pub pulse: Option<(Vec<f64>, Vec<f64>)>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Observation {
    pub sample_index: Option<usize>,
    pub time_s: Option<f64>,
    pub signed_peak: Option<f64>,
    pub peak_excursion: Option<f64>,
    pub left_crossing_s: Option<f64>,
    pub right_crossing_s: Option<f64>,
    pub width_s: Option<f64>,
    pub charge_c: Option<f64>,
    pub i2t_a2s: Option<f64>,
    pub voltage_min_v: Option<f64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct LimitCheck {
    pub metric: &'static str,
    pub unit: String,
    pub minimum: Option<f64>,
    pub maximum: Option<f64>,
    pub measured: Option<f64>,
    pub verdict: Verdict,
}

impl LimitCheck {
    fn new(metric: &'static str, unit: &str, minimum: Option<f64>, maximum: Option<f64>, measured: Option<f64>) -> Self {
        let verdict = match measured {
            None => Verdict::Inconclusive,
            Some(value) if minimum.is_none_or(|min| value >= min) && maximum.is_none_or(|max| value <= max) => Verdict::Pass,
            Some(_) => Verdict::Fail,
        };
        Self {
            metric,
            unit: unit.into(),
            minimum,
            maximum,
            measured,
            verdict,
        }
    }
}

/// Evaluate a completed file. A bad profile is a usage error; a bad or missing
/// input is an inconclusive report, with all requested criteria still listed.
pub fn evaluate(profile: &TestProfile, source: &Path) -> Result<TestReport> {
    profile.validate()?;
    let mut report = TestReport {
        schema_version: SCHEMA_VERSION,
        suite_version: APP_VERSION.into(),
        profile: profile.clone(),
        source: source.into(),
        verdict: Verdict::Inconclusive,
        channels: Vec::with_capacity(profile.channels.len()),
        import_notes: Vec::new(),
        import_warnings: Vec::new(),
        reason: None,
        trigger_time: None,
        recording_sha256: sha256(source).ok(),
    };
    let dataset = match load_recording(source) {
        Ok(dataset) => dataset,
        Err(error) => {
            let reason = format!("{error:#}");
            report.channels.extend(
                profile
                    .channels
                    .iter()
                    .map(|settings| channel_result(settings, None, Err(anyhow::anyhow!("Input not usable")))),
            );
            report.reason = Some(reason);
            return Ok(report);
        }
    };
    report.channels = profile.channels.iter().map(|settings| evaluate_channel(&dataset, settings)).collect();
    report.verdict = combined_verdict(report.channels.iter().map(|channel| channel.verdict));
    report.trigger_time = dataset.trigger_time;
    report.import_notes = dataset.notes;
    report.import_warnings = dataset.metadata.import_warnings;
    if !profile.allow_import_warnings && !report.import_warnings.is_empty() {
        report.verdict = Verdict::Inconclusive;
        report.reason = Some("The input has import warnings; review them before relying on its measurements".into());
    }
    Ok(report)
}

fn sha256(path: &Path) -> std::io::Result<String> {
    use std::fmt::Write as _;

    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    Ok(hash.finalize().iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    }))
}

/// Load a recording for both single-channel and profile checks. Never infer
/// seconds from an increasing counter or an unknown axis unit.
pub fn load_recording(source: &Path) -> Result<Dataset> {
    let dataset = match io::load(source)? {
        Loaded::Dataset(dataset, _) => dataset,
        Loaded::Table(table) => {
            let config = table.declared_time_config().context(
                "The table needs an unambiguous declared time axis with a known unit. Configure the time axis in the Suite and export the dataset first.",
            )?;
            table.to_dataset(&config)?
        }
    };
    export::validate_dataset(&dataset)?;
    Ok(dataset)
}

fn evaluate_channel(dataset: &Dataset, settings: &ChannelProfile) -> ChannelResult {
    let mut matches = dataset.channels.iter().filter(|channel| channel.name == settings.name);
    let Some(channel) = matches.next() else {
        return channel_result(settings, None, Err(anyhow::anyhow!("Channel was not found in the measurement")));
    };
    if matches.next().is_some() {
        return channel_result(settings, None, Err(anyhow::anyhow!("More than one input channel has this exact name")));
    }
    let mut result = channel_result(settings, Some(channel.unit.clone()), observe(channel, settings));
    result.sample_rate_hz = channel.sample_rate().filter(|rate| rate.is_finite());
    result.samples = Some(channel.len());
    result.curve = curve(channel, settings, result.measured.as_ref());
    result
}

fn curve(channel: &Channel, settings: &ChannelProfile, measured: Option<&Observation>) -> Option<Curve> {
    if !channel.x_is_time || channel.len() < 2 {
        return None;
    }
    let (start, end) = (channel.x_at(0), channel.x_at(channel.len() - 1));
    let (start, end) = settings.time_window_s.map_or((start, end), |[a, b]| {
        let margin = (b - a) * 0.1;
        (a - margin, b + margin)
    });
    let excerpt = |from: f64, to: f64, points: usize| {
        let (mut x, mut y) = (Vec::new(), Vec::new());
        for (i, &value) in channel.values.iter().enumerate() {
            let t = channel.x_at(i);
            if t < from || t > to {
                continue;
            }
            // Do not bridge acquisition blocks with a line.
            if !x.is_empty() && channel.metadata.segments.iter().any(|segment| segment.start == i) {
                x.push(t);
                y.push(f64::NAN);
            }
            x.push(t);
            y.push(value);
        }
        decimate_minmax(&x, &y, points)
    };
    let overview = excerpt(start, end, 4000);
    if !overview.1.iter().any(|v| v.is_finite()) {
        return None;
    }
    let pulse = measured
        .and_then(|m| m.left_crossing_s.zip(m.right_crossing_s))
        .filter(|(left, right)| right > left && right - left < 0.2 * (end - start))
        .map(|(left, right)| excerpt(left - (right - left), right + (right - left), 2000));
    Some(Curve { overview, pulse })
}

fn channel_result(settings: &ChannelProfile, unit: Option<String>, observation: Result<(Observation, Option<String>)>) -> ChannelResult {
    let (measured, reason) = match observation {
        Ok((values, reason)) => (Some(values), reason),
        Err(error) => (None, Some(format!("{error:#}"))),
    };
    let limits = &settings.limits;
    let value = |field: fn(&Observation) -> Option<f64>| measured.as_ref().and_then(field);
    let mut checks = Vec::new();
    if limits.peak_min.is_some() || limits.peak_max.is_some() {
        checks.push(LimitCheck::new(
            "peak_excursion",
            &settings.unit,
            limits.peak_min,
            limits.peak_max,
            value(|m| m.peak_excursion),
        ));
    }
    if let Some(max) = limits.width_max_s {
        checks.push(LimitCheck::new("pulse_width", "s", None, Some(max), value(|m| m.width_s)));
    }
    if let Some(max) = limits.charge_abs_max_c {
        checks.push(LimitCheck::new("absolute_charge", "C", None, Some(max), value(|m| m.charge_c.map(f64::abs))));
    }
    if let Some(max) = limits.i2t_max_a2s {
        checks.push(LimitCheck::new("i2t", "A²s", None, Some(max), value(|m| m.i2t_a2s)));
    }
    if let Some(min) = limits.voltage_min_v {
        checks.push(LimitCheck::new("minimum_voltage", "V", Some(min), None, value(|m| m.voltage_min_v)));
    }
    let verdict = combined_verdict(checks.iter().map(|check| check.verdict));
    ChannelResult {
        name: settings.name.clone(),
        expected_unit: settings.unit.clone(),
        unit,
        measured,
        checks,
        verdict,
        reason: reason.or_else(|| {
            (verdict == Verdict::Inconclusive)
                .then(|| "Required measurements are unavailable (for example, both pulse flanks are needed for width and integrals)".into())
        }),
        sample_rate_hz: None,
        samples: None,
        curve: None,
    }
}

fn combined_verdict(verdicts: impl IntoIterator<Item = Verdict>) -> Verdict {
    let mut combined = Verdict::Pass;
    for verdict in verdicts {
        match verdict {
            Verdict::Fail => return Verdict::Fail,
            Verdict::Inconclusive => combined = Verdict::Inconclusive,
            Verdict::Pass => {}
        }
    }
    combined
}

/// Shared help text for command-line acceptance tools.
pub fn verdict_priority_note() -> &'static str {
    tr!(
        "Ein festgestellter Grenzwertverstoß ergibt auch bei weiteren nicht entscheidbaren Kriterien das Urteil Nicht bestanden (Exit 1).",
        "A confirmed limit violation returns failed (exit 1) even if other criteria are inconclusive."
    )
}

fn observe(channel: &Channel, settings: &ChannelProfile) -> Result<(Observation, Option<String>)> {
    ensure!(channel.unit == settings.unit, "Expected unit '{}', found '{}'", settings.unit, channel.unit);
    let raw_minimum = validate_window(channel, settings.time_window_s)?;
    let mut observation = Observation::default();
    if settings.limits.voltage_min_v.is_some() {
        let volts = raw_minimum * classify(&channel.unit).1;
        observation.voltage_min_v = volts.is_finite().then_some(volts);
    }
    if settings.limits.pulse_limits().iter().all(Option::is_none) {
        return Ok((observation, None));
    }

    let options = settings.pulse_options();
    let (peak, metrics) = match pulse::measure(channel, options) {
        Ok(metrics) => (metrics.peak, Some(metrics)),
        Err(error) => {
            // A channel at baseline can fail a minimum peak limit without having flanks.
            let mode = if options.mode == PeakMode::Negative {
                PeakMode::Negative
            } else {
                PeakMode::Positive
            };
            let Some(peak) = pulse::measured_peak(channel, options.range, mode).filter(|peak| peak.value == options.baseline) else {
                return Ok((observation, Some(format!("{error:#}"))));
            };
            (peak, None)
        }
    };
    let excursion = peak.value - options.baseline;
    let correct_polarity = match options.mode {
        PeakMode::Absolute => true,
        PeakMode::Positive => excursion >= 0.0,
        PeakMode::Negative => excursion <= 0.0,
    };
    if !excursion.is_finite() || !correct_polarity {
        return Ok((observation, Some("No valid finite peak excursion at the requested polarity".into())));
    }
    observation.sample_index = Some(peak.index);
    observation.time_s = Some(peak.time);
    observation.signed_peak = Some(peak.value);
    observation.peak_excursion = Some(excursion.abs());
    if let Some(metrics) = metrics {
        let finite = |value: Option<f64>| value.filter(|v| v.is_finite());
        observation.left_crossing_s = finite(metrics.left);
        observation.right_crossing_s = finite(metrics.right);
        observation.width_s = finite(metrics.width).filter(|width| *width > 0.0);
        if observation.width_s.is_some() {
            observation.charge_c = finite(metrics.charge);
            observation.i2t_a2s = finite(metrics.i2t);
        }
    }
    Ok((observation, None))
}

/// Checks that a structurally validated channel covers the requested interval
/// without missing samples or acquisition gaps. Returns its minimum in that interval.
pub fn validate_window(channel: &Channel, window: Option<[f64; 2]>) -> Result<f64> {
    ensure!(
        channel.x_is_time && !channel.is_empty(),
        tr!(
            "Die Prüfung benötigt Messwerte und eine Zeitachse",
            "Acceptance requires recorded values and a time axis"
        )
    );
    let first = channel.x_at(0);
    let last = channel.x_at(channel.len() - 1);
    ensure!(
        first.is_finite() && last.is_finite(),
        tr!("Der aufgezeichnete Zeitbereich ist nicht endlich", "Recorded time range is not finite")
    );
    let (start, end) = window.map_or((first, last), |[a, b]| channel.x.snap_window((a, b)));
    ensure!(
        start >= first && start <= end && end <= last,
        tr!(
            "Die Aufzeichnung deckt das angeforderte Zeitfenster nicht vollständig ab",
            "Recording does not cover the complete requested time window"
        )
    );
    validate_segment_coverage(channel, start, end)?;
    let mut minimum = f64::INFINITY;
    let mut has_missing = false;
    let mut previous = f64::NEG_INFINITY;
    for (index, &value) in channel.values.iter().enumerate() {
        let t = channel.x_at(index);
        // Even positive uniform steps can collapse at a large time origin.
        ensure!(
            t > previous,
            tr!("Zeitwerte müssen streng ansteigen", "Time samples must be strictly increasing")
        );
        previous = t;
        if t >= start && t <= end {
            has_missing |= !value.is_finite();
            minimum = minimum.min(value);
        }
    }
    ensure!(
        !has_missing,
        tr!(
            "Das Zeitfenster enthält fehlende oder nicht endliche Messwerte",
            "Time window contains missing or non-finite samples"
        )
    );
    ensure!(
        minimum.is_finite(),
        tr!("Das Zeitfenster enthält keine Messwerte", "Time window contains no recorded samples")
    );
    Ok(minimum)
}

fn validate_segment_coverage(channel: &Channel, start: f64, end: f64) -> Result<()> {
    let mut segments: Vec<_> = channel.metadata.segments.iter().filter(|segment| segment.len > 0).collect();
    segments.sort_by_key(|segment| segment.start);
    for pair in segments.windows(2) {
        let [left, right] = pair else { unreachable!("window size is two") };
        let boundary = left.start + left.len;
        let before = channel.x_at(boundary - 1);
        let after = channel.x_at(right.start);
        if start >= after || end <= before {
            continue;
        }
        let expected = match channel.x {
            XAxis::Uniform { dx, .. } => Some(dx),
            XAxis::Explicit(_) => {
                // Use intervals next to a documented segment cut, not arbitrary
                // changes elsewhere in an irregular explicit time axis.
                let left_step = (left.len > 1).then(|| before - channel.x_at(boundary - 2));
                let right_step = (right.len > 1).then(|| channel.x_at(right.start + 1) - after);
                left_step.into_iter().chain(right_step).reduce(f64::max)
            }
        };
        ensure!(
            right.start == boundary
                && expected.is_some_and(|step| {
                    let tolerance = step * 1e-6 + before.abs().max(after.abs()) * f64::EPSILON * 4.0;
                    after - before <= step + tolerance
                }),
            tr!(
                "Das Zeitfenster überschreitet eine Aufnahmelücke oder eine nicht verifizierbare Segmentgrenze",
                "Time window crosses an acquisition gap or an unverifiable segment boundary"
            )
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempFile(PathBuf);

    impl TempFile {
        fn json() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let name = format!(
                "suite-acceptance-{}-{}-{}.json",
                std::process::id(),
                std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            Self(std::env::temp_dir().join(name))
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    fn example_profile() -> TestProfile {
        TestProfile {
            name: "Pulse and supply".into(),
            revision: "1".into(),
            channels: vec![
                ChannelProfile {
                    name: "Current".into(),
                    unit: "mA".into(),
                    limits: Limits {
                        peak_min: Some(2000.0),
                        peak_max: Some(2000.0),
                        width_max_s: Some(0.25),
                        charge_abs_max_c: Some(0.375),
                        i2t_max_a2s: Some(0.6),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                ChannelProfile {
                    name: "Supply".into(),
                    unit: "mV".into(),
                    limits: Limits {
                        voltage_min_v: Some(11.5),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    fn channel(name: &str, unit: &str, values: Vec<f64>) -> Channel {
        Channel {
            name: name.into(),
            unit: unit.into(),
            comment: String::new(),
            x: XAxis::Uniform { x0: 0.0, dx: 0.25 },
            x_is_time: true,
            x_unit: "s".into(),
            source_x_unit: "s".into(),
            metadata: Default::default(),
            values,
        }
    }

    #[test]
    fn multi_channel_checks_use_original_samples_and_si_integrals() {
        let file = TempFile::json();
        let dataset = Dataset {
            channels: vec![
                channel("Current", "mA", vec![0.0, 2000.0, 0.0]),
                channel("Supply", "mV", vec![12000.0, 11500.0, 11600.0]),
            ],
            ..Default::default()
        };
        fs::write(&file.0, serde_json::to_vec(&dataset).unwrap()).unwrap();
        let report = evaluate(&example_profile(), &file.0).unwrap();
        assert_eq!(report.verdict, Verdict::Pass);
        assert!(report.channels.iter().all(|channel| channel.verdict == Verdict::Pass));
        let current = report.channels[0].measured.as_ref().unwrap();
        assert_eq!(current.sample_index, Some(1));
        assert_eq!(current.signed_peak, Some(2000.0));
        assert_eq!(current.width_s, Some(0.25));
        assert_eq!(current.charge_c, Some(0.375));
        assert!((current.i2t_a2s.unwrap() - 7.0 / 12.0).abs() < 1e-12);
        assert_eq!(report.channels[1].measured.as_ref().unwrap().voltage_min_v, Some(11.5));

        let mut stricter = example_profile();
        stricter.channels[1].limits.voltage_min_v = Some(12.0);
        assert_eq!(evaluate(&stricter, &file.0).unwrap().verdict, Verdict::Fail);
    }

    #[test]
    fn missing_flank_missing_channel_and_unit_mismatch_never_pass() {
        let mut profile = example_profile();
        profile.channels[0].time_window_s = Some([0.0, 0.25]);
        let dataset = Dataset {
            channels: vec![channel("Current", "mA", vec![0.0, 2000.0, 0.0])],
            ..Default::default()
        };
        let result = evaluate_channel(&dataset, &profile.channels[0]);
        assert_eq!(result.verdict, Verdict::Inconclusive);
        assert_eq!(result.checks[0].verdict, Verdict::Pass);
        assert_eq!(result.checks[1].verdict, Verdict::Inconclusive);
        assert!(result.measured.unwrap().right_crossing_s.is_none());
        let missing = evaluate_channel(&dataset, &profile.channels[1]);
        assert_eq!(missing.verdict, Verdict::Inconclusive);
        assert!(missing.reason.unwrap().contains("not found"));

        profile.channels[0].unit = "A".into();
        let wrong_unit = evaluate_channel(&dataset, &profile.channels[0]);
        assert_eq!(wrong_unit.unit.as_deref(), Some("mA"));
        assert_eq!(wrong_unit.verdict, Verdict::Inconclusive);
        assert!(wrong_unit.reason.unwrap().contains("Expected unit 'A'"));
    }

    #[test]
    fn window_needs_recorded_coverage_finite_samples_and_increasing_time() {
        let mut recording = channel("Current", "mA", vec![0.0, f64::NAN, 1.0]);
        assert!(
            validate_window(&recording, None)
                .unwrap_err()
                .to_string()
                .contains(tr!("nicht endliche Messwerte", "non-finite samples"))
        );
        assert!(
            validate_window(&recording, Some([0.0, 0.75]))
                .unwrap_err()
                .to_string()
                .contains(tr!("angeforderte Zeitfenster", "complete requested time window"))
        );
        assert_eq!(validate_window(&recording, Some([0.5, 0.5])).unwrap(), 1.0);
        recording.x = XAxis::Explicit(vec![0.0, 0.25, 0.25]);
        assert!(
            validate_window(&recording, None)
                .unwrap_err()
                .to_string()
                .contains(tr!("streng ansteigen", "strictly increasing"))
        );
    }

    #[test]
    fn decimal_window_checks_missing_samples_and_voltage_at_the_endpoint() {
        let mut recording = channel("Supply", "mV", vec![12000.0, 12000.0, 12000.0, 9000.0]);
        recording.x = XAxis::Uniform { dx: 0.1, x0: 0.0 };
        let mut settings = example_profile().channels.remove(1);
        settings.time_window_s = Some([0.0, 0.3]);
        let (measurement, _) = observe(&recording, &settings).unwrap();
        assert_eq!(measurement.voltage_min_v, Some(9.0));
        recording.values[3] = f64::NAN;
        assert!(validate_window(&recording, settings.time_window_s).is_err());
        assert_eq!(validate_window(&recording, Some([0.0, 0.29999])).unwrap(), 12000.0);
        recording.x = XAxis::Uniform { dx: 1e-9, x0: 1e12 };
        recording.values.fill(1.0);
        assert!(validate_window(&recording, None).is_err());
    }

    #[test]
    fn acceptance_rejects_an_acquisition_gap_only_if_the_window_crosses_it() {
        let mut recording = channel("Current", "mA", vec![0.0, 3.0, 4.0, 1.0]);
        recording.x = XAxis::Explicit(vec![0.0, 0.25, 2.0, 2.25]);
        recording.metadata.segments = vec![
            crate::data::Segment {
                start: 0,
                len: 2,
                x0: 0.0,
                add_time: 0.0,
            },
            crate::data::Segment {
                start: 2,
                len: 2,
                x0: 2.0,
                add_time: 0.0,
            },
        ];
        assert!(
            validate_window(&recording, None)
                .unwrap_err()
                .to_string()
                .contains(tr!("Aufnahmelücke", "acquisition gap"))
        );
        assert_eq!(validate_window(&recording, Some([0.0, 0.25])).unwrap(), 0.0);
        assert_eq!(validate_window(&recording, Some([2.0, 2.25])).unwrap(), 1.0);

        recording.x = XAxis::Explicit(vec![0.0, 0.25, 0.5, 0.75]);
        recording.metadata.segments[1].x0 = 0.5;
        assert_eq!(validate_window(&recording, None).unwrap(), 0.0);
        recording.metadata.segments.reverse();
        assert_eq!(validate_window(&recording, None).unwrap(), 0.0);
    }

    #[test]
    fn import_warning_and_missing_recording_are_structured_inconclusive_results() {
        let file = TempFile::json();
        let mut profile = example_profile();
        let absent = evaluate(&profile, &file.0).unwrap();
        assert_eq!(absent.verdict, Verdict::Inconclusive);
        assert!(absent.reason.is_some());
        assert_eq!(absent.channels.len(), 2);

        let mut dataset = Dataset {
            channels: vec![channel("Current", "mA", vec![0.0, 2000.0, 0.0]), channel("Supply", "mV", vec![12000.0; 3])],
            ..Default::default()
        };
        dataset.warn_import("Recorded chunk was incomplete".into());
        fs::write(&file.0, serde_json::to_vec(&dataset).unwrap()).unwrap();
        let warning = evaluate(&profile, &file.0).unwrap();
        assert_eq!(warning.verdict, Verdict::Inconclusive);
        assert_eq!(warning.import_warnings, ["Recorded chunk was incomplete"]);
        assert!(warning.channels.iter().all(|channel| channel.verdict == Verdict::Pass));
        profile.allow_import_warnings = true;
        assert_eq!(evaluate(&profile, &file.0).unwrap().verdict, Verdict::Pass);
    }

    #[test]
    fn profile_serde_rejects_mistakes_and_never_overwrites() {
        let file = TempFile::json();
        let profile = example_profile();
        profile.write(&file.0).unwrap();
        assert!(profile.write(&file.0).is_err());
        let read_back = TestProfile::read(&file.0).unwrap();
        assert_eq!(read_back.schema_version, 1);
        assert_eq!(read_back.channels[0].width_fraction, 0.5);
        let mut invalid = serde_json::to_value(profile).unwrap();
        invalid["channels"][1]["limits"]["voltage_min"] = serde_json::json!(12);
        assert!(serde_json::from_value::<TestProfile>(invalid).is_err());
        let mut wrong_unit = read_back;
        wrong_unit.channels[0].unit = "V".into();
        assert!(wrong_unit.validate().is_err());
    }
}
