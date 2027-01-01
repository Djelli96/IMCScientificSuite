//! Compare recorded acceptance reports without reevaluating measurements.

use std::{
    fs::File,
    io::{BufReader, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use anyhow::{Context, Result, ensure};
use scientific_suite::{acceptance::TestProfile, locale::Language};
use serde::{Deserialize, Serialize};

const HELP: &str = "imc_compare_runs REFERENCE.json CANDIDATE.json [CANDIDATE.json ...]

Compare acceptance reports with an identical complete test profile. Writes JSON
to stdout; does not modify inputs or reevaluate verdicts. Candidate statistics
exclude unavailable values and omit the reference. Exit: 0 comparable, 2 error.";

fn main() -> ExitCode {
    Language::from_env().set();
    let paths: Vec<_> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    if paths.iter().any(|path| path == Path::new("--help") || path == Path::new("-h")) {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    if let Err(error) = run(&paths) {
        eprintln!("imc_compare_runs: {error:#}");
        return ExitCode::from(2);
    }
    ExitCode::SUCCESS
}

fn run(paths: &[PathBuf]) -> Result<()> {
    ensure!(paths.len() >= 2, "{HELP}");
    let runs = paths.iter().map(|path| Run::read(path)).collect::<Result<Vec<_>>>()?;
    let report = compare(&runs[0], &runs[1..])?;
    let mut output = std::io::stdout().lock();
    serde_json::to_writer_pretty(&mut output, &report)?;
    writeln!(output)?;
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Verdict {
    Pass,
    Fail,
    Inconclusive,
}

#[derive(Deserialize, Serialize)]
struct RunIdentity {
    id: String,
    recording_sha256: String,
}

#[derive(Deserialize)]
struct Report {
    schema_version: u32,
    suite_version: String,
    source: PathBuf,
    profile: TestProfile,
    verdict: Verdict,
    reason: Option<String>,
    import_warnings: Vec<String>,
    run: Option<RunIdentity>,
    channels: Vec<Channel>,
}

#[derive(Deserialize)]
struct Channel {
    name: String,
    expected_unit: String,
    unit: Option<String>,
    verdict: Verdict,
    reason: Option<String>,
    checks: Vec<Check>,
}

#[derive(Deserialize)]
struct Check {
    metric: String,
    unit: String,
    minimum: Option<f64>,
    maximum: Option<f64>,
    measured: Option<f64>,
    verdict: Verdict,
}

struct Run {
    path: PathBuf,
    report: Report,
}

impl Run {
    fn read(path: &Path) -> Result<Self> {
        let file = File::open(path).with_context(|| format!("Cannot open acceptance report '{}'", path.display()))?;
        let report = serde_json::from_reader(BufReader::new(file)).with_context(|| format!("Cannot read acceptance report '{}'", path.display()))?;
        Ok(Self { path: path.into(), report })
    }

    fn criteria(&self) -> Result<Criteria<'_>> {
        self.checked_criteria()
            .with_context(|| format!("Invalid acceptance report '{}'", self.path.display()))
    }

    fn checked_criteria(&self) -> Result<Criteria<'_>> {
        use std::collections::{BTreeMap, BTreeSet};

        let report = &self.report;
        ensure!(report.schema_version == 1, "Unsupported report schema version {}", report.schema_version);
        report.profile.validate()?;
        ensure!(report.channels.len() == report.profile.channels.len(), "Channel count differs from the profile");
        let mut criteria = BTreeMap::new();
        let settings: BTreeMap<_, _> = report.profile.channels.iter().map(|channel| (channel.name.as_str(), channel)).collect();
        let mut names = BTreeSet::new();
        for channel in &report.channels {
            ensure!(names.insert(channel.name.as_str()), "Duplicate channel '{}'", channel.name);
            let profile = settings
                .get(channel.name.as_str())
                .with_context(|| format!("Unknown channel '{}'", channel.name))?;
            ensure!(channel.expected_unit == profile.unit, "Unexpected profile unit for '{}'", channel.name);
            let limits = &profile.limits;
            let expected = [
                ("peak_excursion", profile.unit.as_str(), limits.peak_min, limits.peak_max),
                ("pulse_width", "s", None, limits.width_max_s),
                ("absolute_charge", "C", None, limits.charge_abs_max_c),
                ("i2t", "A²s", None, limits.i2t_max_a2s),
                ("minimum_voltage", "V", limits.voltage_min_v, None),
            ];
            let expected = expected.into_iter().filter(|(_, _, min, max)| min.is_some() || max.is_some());
            ensure!(
                channel.checks.len() == expected.clone().count(),
                "Wrong number of checks for '{}'",
                channel.name
            );
            for check in &channel.checks {
                ensure!(
                    expected
                        .clone()
                        .any(|(metric, unit, min, max)| { check.metric == metric && check.unit == unit && check.minimum == min && check.maximum == max }),
                    "Criterion, unit or limits differ from the profile for '{} / {}'",
                    channel.name,
                    check.metric
                );
                ensure!(
                    check.measured.is_none() || channel.unit.as_deref() == Some(profile.unit.as_str()),
                    "Reported measurement has an unexpected unit for '{}'",
                    channel.name
                );
                let key = (channel.name.as_str(), check.metric.as_str());
                ensure!(
                    criteria.insert(key, (channel, check)).is_none(),
                    "Duplicate check '{} / {}'",
                    channel.name,
                    check.metric
                );
            }
        }
        Ok(criteria)
    }

    fn summary(&self) -> RunSummary<'_> {
        RunSummary {
            report_path: &self.path,
            source: &self.report.source,
            suite_version: &self.report.suite_version,
            identity: self.report.run.as_ref(),
            verdict: self.report.verdict,
            reason: self.report.reason.as_deref(),
            import_warnings: &self.report.import_warnings,
        }
    }

    fn point<'a>(&'a self, (channel, check): (&'a Channel, &'a Check)) -> Point<'a> {
        let unavailable = if !self.report.profile.allow_import_warnings && !self.report.import_warnings.is_empty() {
            Some(self.report.reason.as_deref().unwrap_or("Import warnings prevent comparison"))
        } else if check.verdict == Verdict::Inconclusive || check.measured.is_none() {
            Some(
                channel
                    .reason
                    .as_deref()
                    .or(self.report.reason.as_deref())
                    .unwrap_or("Criterion cannot be evaluated"),
            )
        } else {
            None
        };
        Point {
            measured: check.measured,
            verdict: check.verdict,
            channel_verdict: channel.verdict,
            unavailable,
        }
    }
}

type Criteria<'a> = std::collections::BTreeMap<(&'a str, &'a str), (&'a Channel, &'a Check)>;

#[derive(Serialize)]
struct RunSummary<'a> {
    report_path: &'a Path,
    source: &'a Path,
    suite_version: &'a str,
    identity: Option<&'a RunIdentity>,
    verdict: Verdict,
    reason: Option<&'a str>,
    import_warnings: &'a [String],
}

#[derive(Serialize)]
struct Point<'a> {
    measured: Option<f64>,
    verdict: Verdict,
    channel_verdict: Verdict,
    unavailable: Option<&'a str>,
}

impl Point<'_> {
    fn usable_value(&self) -> Option<f64> {
        self.measured.filter(|_| self.unavailable.is_none())
    }
}

#[derive(Serialize)]
struct Difference<'a> {
    #[serde(flatten)]
    point: Point<'a>,
    delta: Option<f64>,
    absolute_delta: Option<f64>,
    delta_unavailable: Option<&'a str>,
}

#[derive(Serialize)]
struct Summary {
    count: usize,
    minimum: Option<f64>,
    maximum: Option<f64>,
    mean: Option<f64>,
}

impl Summary {
    fn of(values: impl Iterator<Item = f64> + Clone) -> Self {
        let (count, minimum, maximum) = values.clone().fold((0, f64::INFINITY, f64::NEG_INFINITY), |(n, min, max), value| {
            (n + 1, min.min(value), max.max(value))
        });
        if count == 0 {
            return Self {
                count,
                minimum: None,
                maximum: None,
                mean: None,
            };
        }
        // Normalize before summing so a finite series of very large values
        // cannot produce an infinite intermediate sum.
        let scale = minimum.abs().max(maximum.abs());
        let mean = if scale > 0.0 {
            (values.map(|value| value / scale).sum::<f64>() / count as f64).clamp(-1.0, 1.0) * scale
        } else {
            0.0
        };
        Self {
            count,
            minimum: Some(minimum),
            maximum: Some(maximum),
            mean: Some(mean),
        }
    }
}

#[derive(Serialize)]
struct Criterion<'a> {
    channel: &'a str,
    metric: &'a str,
    unit: &'a str,
    minimum_limit: Option<f64>,
    maximum_limit: Option<f64>,
    reference: Point<'a>,
    // Same order as the top-level candidates.
    candidates: Vec<Difference<'a>>,
    measured_summary: Summary,
    delta_summary: Summary,
    absolute_delta_summary: Summary,
}

#[derive(Serialize)]
struct Comparison<'a> {
    schema_version: u32,
    profile: &'a TestProfile,
    reference: RunSummary<'a>,
    candidates: Vec<RunSummary<'a>>,
    criteria: Vec<Criterion<'a>>,
}

fn compare<'a>(reference: &'a Run, candidates: &'a [Run]) -> Result<Comparison<'a>> {
    let reference_checks = reference.criteria()?;
    let reference_profile = serde_json::to_value(&reference.report.profile)?;
    let mut candidate_checks = Vec::new();
    for candidate in candidates {
        let checks = candidate.criteria()?;
        ensure!(
            serde_json::to_value(&candidate.report.profile)? == reference_profile,
            "The complete test profile in '{}' does not match the reference",
            candidate.path.display()
        );
        candidate_checks.push(checks);
    }
    let criteria = reference_checks
        .into_iter()
        .map(|((channel, metric), (channel_result, check))| {
            let reference = reference.point((channel_result, check));
            let parts: Vec<_> = candidates
                .iter()
                .zip(&candidate_checks)
                .map(|(run, index)| {
                    let point = run.point(index[&(channel, metric)]);
                    let values = point.usable_value().zip(reference.usable_value());
                    let delta = values.map(|(current, base)| current - base).filter(|delta| delta.is_finite());
                    let delta_unavailable = if delta.is_some() {
                        None
                    } else if values.is_some() {
                        Some("Difference exceeds the numeric range")
                    } else if reference.usable_value().is_none() {
                        Some("Reference criterion is unavailable")
                    } else {
                        point.unavailable
                    };
                    Difference {
                        point,
                        delta,
                        absolute_delta: delta.map(f64::abs),
                        delta_unavailable,
                    }
                })
                .collect();
            Criterion {
                channel,
                metric,
                unit: &check.unit,
                minimum_limit: check.minimum,
                maximum_limit: check.maximum,
                reference,
                measured_summary: Summary::of(parts.iter().filter_map(|row| row.point.usable_value())),
                delta_summary: Summary::of(parts.iter().filter_map(|row| row.delta)),
                absolute_delta_summary: Summary::of(parts.iter().filter_map(|row| row.absolute_delta)),
                candidates: parts,
            }
        })
        .collect();
    Ok(Comparison {
        schema_version: 1,
        profile: &reference.report.profile,
        reference: reference.summary(),
        candidates: candidates.iter().map(Run::summary).collect(),
        criteria,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn document(measured: Option<f64>, verdict: &str) -> Value {
        let reason = measured.is_none().then_some("No valid pulse");
        json!({
            "schema_version": 1,
            "suite_version": "0.7.1",
            "source": "completed.raw",
            "verdict": verdict,
            "import_warnings": [],
            "profile": {
                "schema_version": 1,
                "name": "Inrush",
                "revision": "1",
                "channels": [{ "name": "Strom", "unit": "A", "limits": { "peak_max": 14.0 } }]
            },
            "channels": [{
                "name": "Strom", "expected_unit": "A", "unit": "A", "verdict": verdict, "reason": reason,
                "checks": [{ "metric": "peak_excursion", "unit": "A", "maximum": 14.0,
                             "measured": measured, "verdict": verdict }]
            }]
        })
    }

    fn fixture(document: Value) -> Run {
        Run {
            path: "report.json".into(),
            report: serde_json::from_value(document).unwrap(),
        }
    }

    #[test]
    fn comparison_keeps_verdicts_run_identity_and_unavailable_reasons() {
        let mut reference = document(Some(12.0), "pass");
        reference["run"] = json!({"id": "run-reference", "recording_sha256": "abc"});
        let reference = fixture(reference);
        let candidates = [
            fixture(document(Some(10.0), "pass")),
            fixture(document(Some(15.0), "fail")),
            fixture(document(None, "inconclusive")),
        ];
        let comparison = serde_json::to_value(compare(&reference, &candidates).unwrap()).unwrap();
        assert_eq!(comparison["reference"]["identity"]["id"], "run-reference");
        assert!(comparison["candidates"][0]["identity"].is_null());
        assert_eq!(comparison["candidates"][1]["verdict"], "fail");
        let result = &comparison["criteria"][0];
        assert_eq!(result["candidates"][0]["delta"], -2.0);
        assert_eq!(result["candidates"][1]["absolute_delta"], 3.0);
        assert_eq!(result["candidates"][2]["unavailable"], "No valid pulse");
        assert!(result["candidates"][2]["delta"].is_null());
        assert_eq!(result["delta_summary"], json!({ "count": 2, "minimum": -2.0, "maximum": 3.0, "mean": 0.5 }));
        assert_eq!(result["absolute_delta_summary"]["mean"], 2.5);
    }

    #[test]
    fn different_profile_settings_or_criterion_unit_are_rejected() {
        let reference = fixture(document(Some(12.0), "pass"));
        let mut different_profile = document(Some(11.0), "pass");
        different_profile["profile"]["channels"][0]["time_window_s"] = json!([0.0, 0.1]);
        let runs = [fixture(different_profile)];
        assert!(format!("{:#}", compare(&reference, &runs).err().unwrap()).contains("complete test profile"));

        let mut wrong_unit = document(Some(11.0), "pass");
        wrong_unit["channels"][0]["checks"][0]["unit"] = json!("mA");
        let runs = [fixture(wrong_unit)];
        assert!(format!("{:#}", compare(&reference, &runs).err().unwrap()).contains("Criterion, unit or limits"));
    }

    #[test]
    fn disallowed_import_warning_retains_numbers_but_excludes_comparison() {
        let reference = fixture(document(Some(12.0), "pass"));
        let mut incomplete = document(Some(11.0), "pass");
        incomplete["verdict"] = json!("inconclusive");
        incomplete["import_warnings"] = json!(["Missing bytes"]);
        incomplete["reason"] = json!("Review input warnings");
        let runs = [fixture(incomplete)];
        let comparison = serde_json::to_value(compare(&reference, &runs).unwrap()).unwrap();
        let result = &comparison["criteria"][0];
        assert_eq!(result["candidates"][0]["measured"], 11.0);
        assert_eq!(result["candidates"][0]["delta_unavailable"], "Review input warnings");
        assert_eq!(result["measured_summary"]["count"], 0);
        assert_eq!(result["delta_summary"]["count"], 0);
    }
}
