//! Evaluate explicit acceptance limits against a recorded measurement.

use std::{
    io::{Write, stdout},
    path::{Path, PathBuf},
    process::ExitCode,
};

use anyhow::{Context, Result, bail, ensure};
use scientific_suite::{
    acceptance::{self, TestProfile, Verdict},
    acceptance_report,
    analysis::pulse::{self, PeakMode, PulseOptions},
    data::{Channel, Dataset},
    locale::Language,
};
use serde::Serialize;

const HELP: &str = "imc_test FILE --channel NAME [limits] [options]
imc_test FILE --profile PROFILE.json [--pdf REPORT.pdf]

Run an offline acceptance test and print a JSON result. At least one limit
is required. Limits are inclusive; no hardware commands are issued.
Tables require a declared time column with a known time unit.

  --peak-min VALUE         Minimum peak excursion from baseline, in channel units
  --peak-max VALUE         Maximum peak excursion from baseline, in channel units
  --width-max SECONDS      Maximum pulse width at the selected fraction
  --expect-unit UNIT       Require the channel to have this exact unit
  --window FROM TO         Inclusive evaluation interval in seconds
  --polarity MODE          absolute (default), positive, or negative
  --baseline VALUE         Baseline in channel units (default: 0)
  --width-fraction VALUE   Fraction of peak excursion for width (default: 0.5)
  --allow-import-warnings  Evaluate limits even if import produced warnings
  -h, --help               Show help

The report includes the signed original sample and the nonnegative excursion
used for limits. Missing flanks cannot satisfy a width limit. Import warnings
make the test inconclusive unless explicitly allowed. Informational notes do not.
Exit codes: 0 passed, 1 failed, 2 inconclusive, 3 usage/output error.";

struct Args {
    input: PathBuf,
    channel: String,
    expected_unit: Option<String>,
    peak_min: Option<f64>,
    peak_max: Option<f64>,
    width_max: Option<f64>,
    pulse: PulseOptions,
    allow_import_warnings: bool,
}

fn main() -> ExitCode {
    Language::from_env().set();
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| matches!(arg.as_str(), "--help" | "-h")) {
        println!("{HELP}\n{}", acceptance::verdict_priority_note());
        return ExitCode::SUCCESS;
    }
    let result = if args.get(1).is_some_and(|argument| argument == "--profile") {
        run_profile(&args)
    } else {
        parse_args(&args).and_then(run)
    };
    match result {
        Ok(verdict) => ExitCode::from(match verdict {
            Verdict::Pass => 0,
            Verdict::Fail => 1,
            Verdict::Inconclusive => 2,
        }),
        Err(error) => {
            eprintln!("imc_test: {error:#}");
            ExitCode::from(3)
        }
    }
}

fn run_profile(args: &[String]) -> Result<Verdict> {
    let (source, profile, pdf) = match args {
        [source, _, profile] => (source, profile, None),
        [source, _, profile, flag, pdf] if flag == "--pdf" => (source, profile, Some(pdf)),
        _ => bail!("Use: imc_test FILE --profile PROFILE.json [--pdf REPORT.pdf]"),
    };
    let profile = TestProfile::read(Path::new(profile))?;
    let result = acceptance::evaluate(&profile, Path::new(source))?;
    if let Some(path) = pdf {
        acceptance_report::write_pdf(&result, Path::new(path))?;
    }
    let mut output = stdout().lock();
    serde_json::to_writer_pretty(&mut output, &result)?;
    writeln!(output)?;
    output.flush()?;
    Ok(result.verdict)
}

fn parse_args(args: &[String]) -> Result<Args> {
    let mut args = args.iter().map(String::as_str);
    let input = args.next().filter(|s| !s.starts_with('-')).context("Supply a measurement file; use --help")?;
    let mut result = Args {
        input: input.into(),
        channel: String::new(),
        expected_unit: None,
        peak_min: None,
        peak_max: None,
        width_max: None,
        pulse: PulseOptions::default(),
        allow_import_warnings: false,
    };
    while let Some(flag) = args.next() {
        let mut next = || args.next().with_context(|| format!("{flag} requires a value"));
        let mut number = || {
            let value = next()?.parse::<f64>().with_context(|| format!("{flag} requires a number"))?;
            ensure!(value.is_finite(), "{flag} requires a finite number");
            Ok::<_, anyhow::Error>(value)
        };
        match flag {
            "--channel" => result.channel = next()?.into(),
            "--expect-unit" => result.expected_unit = Some(next()?.into()),
            "--peak-min" => result.peak_min = Some(number()?),
            "--peak-max" => result.peak_max = Some(number()?),
            "--width-max" => result.width_max = Some(number()?),
            "--window" => {
                let from = number()?;
                let to = number()?;
                ensure!(from <= to, "--window requires FROM <= TO");
                result.pulse.range = Some((from, to));
            }
            "--polarity" => {
                result.pulse.mode = match next()? {
                    "absolute" => PeakMode::Absolute,
                    "positive" => PeakMode::Positive,
                    "negative" => PeakMode::Negative,
                    _ => bail!("--polarity must be absolute, positive or negative"),
                };
            }
            "--baseline" => result.pulse.baseline = number()?,
            "--width-fraction" => result.pulse.fraction = number()?,
            "--allow-import-warnings" => result.allow_import_warnings = true,
            _ => bail!("Unknown option {flag}; use --help"),
        }
    }
    ensure!(!result.channel.is_empty(), "--channel is required");
    let limits = [result.peak_min, result.peak_max, result.width_max];
    ensure!(limits.iter().any(Option::is_some), "Supply at least one acceptance limit");
    ensure!(limits.into_iter().flatten().all(|n| n >= 0.0), "Limits must be nonnegative");
    ensure!(
        result.peak_min.zip(result.peak_max).is_none_or(|(min, max)| min <= max),
        "--peak-min must not exceed --peak-max"
    );
    ensure!(
        result.pulse.fraction > 0.0 && result.pulse.fraction < 1.0,
        "--width-fraction must be greater than 0 and less than 1"
    );
    Ok(result)
}

#[derive(Serialize)]
struct Observation {
    sample_index: usize,
    time_s: f64,
    signed_peak: f64,
    peak_excursion: f64,
    left_crossing_s: Option<f64>,
    right_crossing_s: Option<f64>,
    width_s: Option<f64>,
    charge_c: Option<f64>,
    i2t_a2s: Option<f64>,
}

#[derive(Serialize)]
struct LimitCheck {
    metric: &'static str,
    unit: Option<String>,
    minimum: Option<f64>,
    maximum: Option<f64>,
    measured: Option<f64>,
    verdict: Verdict,
}

impl LimitCheck {
    fn new(metric: &'static str, unit: Option<&str>, minimum: Option<f64>, maximum: Option<f64>, measured: Option<f64>) -> Self {
        let verdict = match measured {
            Some(value) if minimum.is_none_or(|min| value >= min) && maximum.is_none_or(|max| value <= max) => Verdict::Pass,
            Some(_) => Verdict::Fail,
            None => Verdict::Inconclusive,
        };
        Self {
            metric,
            unit: unit.map(str::to_owned),
            minimum,
            maximum,
            measured,
            verdict,
        }
    }
}

#[derive(Serialize)]
struct Report<'a> {
    schema_version: u32,
    source: &'a Path,
    channel: &'a str,
    channel_unit: Option<String>,
    expected_unit: Option<&'a str>,
    polarity: &'static str,
    baseline: f64,
    width_fraction: f64,
    time_window_s: Option<(f64, f64)>,
    measurement: Option<Observation>,
    checks: Vec<LimitCheck>,
    verdict: Verdict,
    import_notes: Vec<String>,
    import_warnings: Vec<String>,
    allow_import_warnings: bool,
    reason: Option<String>,
}

fn run(args: Args) -> Result<Verdict> {
    let mut report = Report {
        schema_version: 1,
        source: &args.input,
        channel: &args.channel,
        channel_unit: None,
        expected_unit: args.expected_unit.as_deref(),
        polarity: match args.pulse.mode {
            PeakMode::Absolute => "absolute",
            PeakMode::Positive => "positive",
            PeakMode::Negative => "negative",
        },
        baseline: args.pulse.baseline,
        width_fraction: args.pulse.fraction,
        time_window_s: args.pulse.range,
        measurement: None,
        checks: Vec::new(),
        verdict: Verdict::Inconclusive,
        import_notes: Vec::new(),
        import_warnings: Vec::new(),
        allow_import_warnings: args.allow_import_warnings,
        reason: None,
    };

    match inspect(&args, &mut report) {
        Ok(measurement) => report.measurement = Some(measurement),
        Err(error) => report.reason = Some(format!("{error:#}")),
    }
    let (checks, verdict, reason) = evaluate(&args, report.channel_unit.as_deref(), report.measurement.as_ref(), &report.import_warnings);
    if report.reason.is_none() {
        report.reason = reason.map(str::to_owned);
    }
    report.checks = checks;
    report.verdict = verdict;
    let mut output = stdout().lock();
    serde_json::to_writer_pretty(&mut output, &report)?;
    writeln!(output)?;
    output.flush()?;
    Ok(verdict)
}

fn inspect(args: &Args, report: &mut Report<'_>) -> Result<Observation> {
    let dataset = acceptance::load_recording(&args.input)?;
    report.import_notes = dataset.notes.clone();
    report.import_warnings = dataset.metadata.import_warnings.clone();
    let ch = select_channel(&dataset, &args.channel)?;
    report.channel_unit = Some(ch.unit.clone());
    if let Some(unit) = &args.expected_unit {
        ensure!(ch.unit == *unit, "Expected unit '{unit}', found '{}'", ch.unit);
    }
    observe(ch, args.pulse)
}

fn select_channel<'a>(dataset: &'a Dataset, name: &str) -> Result<&'a Channel> {
    let mut matches = dataset.channels.iter().filter(|channel| channel.name == name);
    let channel = matches.next().with_context(|| format!("Channel '{name}' not found"))?;
    ensure!(matches.next().is_none(), "Channel '{name}' is ambiguous");
    Ok(channel)
}

fn observe(channel: &Channel, options: PulseOptions) -> Result<Observation> {
    acceptance::validate_window(channel, options.range.map(|(start, end)| [start, end]))?;
    let (peak, metrics) = match pulse::measure(channel, options) {
        Ok(metrics) => (metrics.peak, Some(metrics)),
        Err(error) => {
            // A flat baseline has a valid measured peak excursion of zero but
            // no pulse width. Do not lose that value for amplitude-only tests.
            let mode = if options.mode == PeakMode::Negative {
                PeakMode::Negative
            } else {
                PeakMode::Positive
            };
            let peak = pulse::measured_peak(channel, options.range, mode).filter(|peak| peak.value == options.baseline);
            (peak.ok_or(error)?, None)
        }
    };
    let delta = peak.value - options.baseline;
    ensure!(delta.is_finite(), "Peak excursion is outside the representable range");
    ensure!(
        match options.mode {
            PeakMode::Absolute => true,
            PeakMode::Positive => delta >= 0.0,
            PeakMode::Negative => delta <= 0.0,
        },
        "No valid sample at the requested polarity"
    );
    let finite = |select: fn(&pulse::PulseMetrics) -> Option<f64>| metrics.as_ref().and_then(select).filter(|n| n.is_finite());
    Ok(Observation {
        sample_index: peak.index,
        time_s: peak.time,
        signed_peak: peak.value,
        peak_excursion: delta.abs(),
        left_crossing_s: finite(|m| m.left),
        right_crossing_s: finite(|m| m.right),
        width_s: finite(|m| m.width).filter(|width| *width > 0.0),
        charge_c: finite(|m| m.charge),
        i2t_a2s: finite(|m| m.i2t),
    })
}

fn evaluate(args: &Args, unit: Option<&str>, measured: Option<&Observation>, import_warnings: &[String]) -> (Vec<LimitCheck>, Verdict, Option<&'static str>) {
    let mut checks = Vec::new();
    if args.peak_min.is_some() || args.peak_max.is_some() {
        checks.push(LimitCheck::new(
            "peak_excursion",
            unit,
            args.peak_min,
            args.peak_max,
            measured.map(|m| m.peak_excursion),
        ));
    }
    if let Some(maximum) = args.width_max {
        checks.push(LimitCheck::new("pulse_width", Some("s"), None, Some(maximum), measured.and_then(|m| m.width_s)));
    }
    let (verdict, reason) = if !import_warnings.is_empty() && !args.allow_import_warnings {
        (
            Verdict::Inconclusive,
            Some("Review the import warnings before rerunning with --allow-import-warnings"),
        )
    } else if checks.iter().any(|check| check.verdict == Verdict::Fail) {
        (Verdict::Fail, None)
    } else if checks.iter().any(|check| check.verdict == Verdict::Inconclusive) {
        (
            Verdict::Inconclusive,
            Some("Both pulse flanks are required for a width limit; the full width could not be measured"),
        )
    } else {
        (Verdict::Pass, None)
    };
    (checks, verdict, reason)
}

#[cfg(test)]
mod tests {
    use super::*;
    use scientific_suite::data::XAxis;

    fn options(flags: &[&str]) -> Result<Args> {
        parse_args(
            &["recording.raw", "--channel", "Current"]
                .into_iter()
                .chain(flags.iter().copied())
                .map(str::to_string)
                .collect::<Vec<_>>(),
        )
    }

    fn channel(values: Vec<f64>) -> Channel {
        Channel {
            name: "Current".into(),
            unit: "mA".into(),
            comment: String::new(),
            values,
            x: XAxis::Uniform { dx: 0.25, x0: 0.0 },
            x_is_time: true,
            x_unit: "s".into(),
            source_x_unit: "s".into(),
            metadata: Default::default(),
        }
    }

    #[test]
    fn accepts_inclusive_limits_without_losing_signed_peak_or_units() {
        let args = options(&[
            "--peak-min",
            "20",
            "--peak-max",
            "20",
            "--width-max",
            "0.25",
            "--baseline",
            "5",
            "--polarity",
            "negative",
        ])
        .unwrap();
        let ch = channel(vec![5.0, -15.0, 5.0]);
        let result = observe(&ch, args.pulse).unwrap();
        assert_eq!(result.signed_peak, -15.0);
        assert_eq!(result.peak_excursion, 20.0);
        assert_eq!(result.sample_index, 1);
        let (checks, verdict, _) = evaluate(&args, Some(&ch.unit), Some(&result), &[]);
        assert_eq!(verdict, Verdict::Pass);
        assert_eq!(checks[0].unit.as_deref(), Some("mA"));
        assert_eq!(checks[1].measured, Some(0.25));
    }

    #[test]
    fn required_width_is_inconclusive_if_flank_falls_outside_window() {
        let args = options(&["--peak-min", "20", "--width-max", "1", "--window", "0", "0.25"]).unwrap();
        let result = observe(&channel(vec![0.0, 20.0, 0.0]), args.pulse).unwrap();
        assert_eq!(result.right_crossing_s, None);
        let (checks, verdict, _) = evaluate(&args, Some("mA"), Some(&result), &[]);
        assert_eq!(checks[0].verdict, Verdict::Pass);
        assert_eq!(checks[1].verdict, Verdict::Inconclusive);
        assert_eq!(verdict, Verdict::Inconclusive);
    }

    #[test]
    fn baseline_only_measurement_fails_a_positive_minimum() {
        let args = options(&["--peak-min", "1", "--baseline", "5"]).unwrap();
        let result = observe(&channel(vec![5.0, 5.0, 5.0]), args.pulse).unwrap();
        assert_eq!(result.signed_peak, 5.0);
        assert_eq!(evaluate(&args, Some("mA"), Some(&result), &[]).1, Verdict::Fail);
    }

    #[test]
    fn import_warning_requires_explicit_opt_in_before_pass() {
        let args = options(&["--peak-min", "10"]).unwrap();
        let result = observe(&channel(vec![0.0, 20.0, 0.0]), args.pulse).unwrap();
        let notes = vec!["Samples missing after truncated block".to_string()];
        let (checks, verdict, reason) = evaluate(&args, Some("mA"), Some(&result), &notes);
        assert_eq!(checks[0].verdict, Verdict::Pass);
        assert_eq!(verdict, Verdict::Inconclusive);
        assert!(reason.unwrap().contains("--allow-import-warnings"));
        let allowed = options(&["--peak-min", "10", "--allow-import-warnings"]).unwrap();
        assert_eq!(evaluate(&allowed, Some("mA"), Some(&result), &notes).1, Verdict::Pass);
    }

    #[test]
    fn rejects_invalid_limits_and_ambiguous_channel_names() {
        assert!(options(&[]).is_err());
        assert!(options(&["--peak-min", "NaN"]).is_err());
        assert!(options(&["--peak-min", "2", "--peak-max", "1"]).is_err());
        assert!(options(&["--width-max", "1", "--window", "1", "0"]).is_err());
        let ch = channel(vec![1.0]);
        let dataset = Dataset {
            channels: vec![ch.clone(), ch],
            ..Default::default()
        };
        assert!(select_channel(&dataset, "Current").is_err());
    }
}
