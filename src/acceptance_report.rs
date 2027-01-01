//! A single acceptance result feeds the machine-readable and PDF reports.

use std::{fs::OpenOptions, io::Write, path::Path};

use anyhow::{Context, Result};
use serde::Serialize;

use crate::{
    acceptance::{ChannelProfile, ChannelResult, Polarity, TestReport, Verdict},
    analysis::quantity::classify,
    report::{
        self, AnalysisOutput, PlotSpec, Series, Table, Value,
        document::{ReportData, ReportMeta, ReportOptions},
    },
};

/// Identifies a completed STUDIO handoff and the exact submitted recording.
#[derive(Debug, Serialize)]
pub struct RunIdentity {
    pub id: String,
    pub recording_sha256: String,
}

pub fn write_json(result: &TestReport, path: &Path) -> Result<()> {
    write_new(path, &json_bytes(result, None)?)
}

pub fn write_pdf(result: &TestReport, path: &Path) -> Result<()> {
    write_new(path, &pdf_bytes(result, None)?)
}

pub fn write_run_json(result: &TestReport, run: &RunIdentity, path: &Path) -> Result<()> {
    write_new(path, &json_bytes(result, Some(run))?)
}

pub fn write_run_pdf(result: &TestReport, run: &RunIdentity, path: &Path) -> Result<()> {
    write_new(path, &pdf_bytes(result, Some(run))?)
}

fn json_bytes(result: &TestReport, run: Option<&RunIdentity>) -> Result<Vec<u8>> {
    #[derive(Serialize)]
    struct Document<'a> {
        #[serde(flatten)]
        report: &'a TestReport,
        #[serde(skip_serializing_if = "Option::is_none")]
        run: Option<&'a RunIdentity>,
    }

    let mut bytes = serde_json::to_vec_pretty(&Document { report: result, run })?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn pdf_bytes(result: &TestReport, run: Option<&RunIdentity>) -> Result<Vec<u8>> {
    let mut report = document(result, run);
    let composed = report::document::compose(&report).or_else(|error| {
        // A missing system font must not prevent the record of a completed test.
        report.options.include_plots = false;
        for section in &mut report.sections {
            if !section.plots.is_empty() {
                section.summary.push(tr_fmt!(
                    "Messkurve nicht darstellbar: {error:#}",
                    "Recorded curve could not be drawn: {error:#}"
                ));
            }
        }
        report::document::compose(&report)
    })?;
    report::pdf::render(&report, &composed)
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path).with_context(|| {
        tr_fmt!(
            "Bericht '{}' kann nicht neu angelegt werden",
            "Could not create new report '{}'",
            path.display()
        )
    })?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .with_context(|| tr_fmt!("Bericht '{}' konnte nicht geschrieben werden", "Could not write report '{}'", path.display()))
}

pub fn verdict_label(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::Pass => tr!("Bestanden", "Passed"),
        Verdict::Fail => tr!("Nicht bestanden", "Failed"),
        Verdict::Inconclusive => tr!("Nicht entscheidbar", "Inconclusive"),
    }
}

pub fn metric_label(metric: &str) -> &str {
    match metric {
        "peak_excursion" => tr!("Spitzenauslenkung", "Peak excursion"),
        "pulse_width" => tr!("Pulsbreite", "Pulse width"),
        "absolute_charge" => tr!("Ladungsbetrag", "Absolute charge"),
        "i2t" => "I²t",
        "minimum_voltage" => tr!("Minimale Spannung", "Minimum voltage"),
        _ => metric,
    }
}

/// Reason in the report language. The JSON record keeps the stable English text.
pub fn reason_label(reason: &str) -> String {
    let translated = match reason {
        "Input not usable" => tr!("Eingabedatei nicht verwertbar", "Input not usable"),
        "Channel was not found in the measurement" => tr!("Kanal in der Messung nicht gefunden", "Channel was not found in the measurement"),
        "More than one input channel has this exact name" => {
            tr!(
                "Mehrere Kanäle der Messung tragen genau diesen Namen",
                "More than one input channel has this exact name"
            )
        }
        "The input has import warnings; review them before relying on its measurements" => tr!(
            "Beim Import traten Warnungen auf; vor Verwendung der Messwerte prüfen",
            "The input has import warnings; review them before relying on its measurements"
        ),
        "Required measurements are unavailable (for example, both pulse flanks are needed for width and integrals)" => tr!(
            "Benötigte Messwerte fehlen (Breite und Integrale erfordern zum Beispiel beide Pulsflanken)",
            "Required measurements are unavailable (for example, both pulse flanks are needed for width and integrals)"
        ),
        "No valid finite peak excursion at the requested polarity" => tr!(
            "Keine gültige Spitzenauslenkung in der geforderten Polarität",
            "No valid finite peak excursion at the requested polarity"
        ),
        _ => {
            let units = reason
                .strip_prefix("Expected unit '")
                .and_then(|rest| rest.strip_suffix('\'')?.split_once("', found '"));
            return units.map_or_else(
                || reason.to_string(),
                |(expected, found)| {
                    tr_fmt!(
                        "Einheit '{expected}' erwartet, '{found}' gefunden",
                        "Expected unit '{expected}', found '{found}'"
                    )
                },
            );
        }
    };
    translated.into()
}

fn display_number(value: Option<f64>) -> Value {
    // Preserve the comparison precision rather than rounding close to a limit.
    value.map_or_else(|| "–".into(), |value| report::fmt_exact(value).into())
}

/// Evaluated signal with limits, time window and measured pulse flanks.
fn curve_plots(settings: &ChannelProfile, channel: &ChannelResult) -> Vec<PlotSpec> {
    let Some(curve) = &channel.curve else { return vec![] };
    let unit = channel.unit.as_deref().unwrap_or("");
    let measured = channel.measured.as_ref();
    let direction = match settings.polarity {
        Polarity::Positive => 1.0,
        Polarity::Negative => -1.0,
        Polarity::Absolute => measured
            .and_then(|m| m.signed_peak)
            .map_or(1.0, |peak| if peak < settings.baseline { -1.0 } else { 1.0 }),
    };
    let largest = curve
        .overview
        .1
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .fold(settings.baseline.abs(), |a, v| a.max(v.abs()));
    let limits = &settings.limits;
    let excursion = |limit: Option<f64>| limit.map(|limit| settings.baseline + direction * limit);
    let hlines: Vec<(f64, String)> = [
        ("Min", excursion(limits.peak_min)),
        ("Max", excursion(limits.peak_max)),
        ("Min", limits.voltage_min_v.map(|limit| limit / classify(unit).1)),
    ]
    .into_iter()
    .filter_map(|(name, level)| Some((name, level?)))
    // A remote limit would flatten the signal; the table states it anyway.
    .filter(|(_, level)| level.abs() <= 5.0 * largest)
    .map(|(name, level)| (level, format!("{name} {} {unit}", report::fmt_num(level))))
    .collect();
    let window = settings.time_window_s.into_iter().flatten();
    let window = window.map(|t| (t, tr!("Zeitfenster", "Time window").to_string()));
    let flanks = measured.and_then(|m| m.left_crossing_s.zip(m.right_crossing_s)).map(|(a, b)| [a, b]);
    let flanks = flanks.into_iter().flatten().map(|t| (t, tr!("Pulsbreite", "Pulse width").to_string()));
    let markers: Vec<_> = window.chain(flanks).collect();
    let plot = |title: String, (x, y): &(Vec<f64>, Vec<f64>)| {
        PlotSpec::xy(
            title,
            tr!("Zeit [s]", "Time [s]"),
            tr_fmt!("Messwert [{unit}]", "Measured [{unit}]"),
            vec![Series::line(channel.name.clone(), x.clone(), y.clone())],
        )
        .with_hlines(hlines.clone())
        .with_vlines(markers.clone())
    };
    let name = &channel.name;
    let mut plots = vec![plot(tr_fmt!("Ausgewertetes Signal – {name}", "Evaluated signal – {name}"), &curve.overview)];
    if let Some(pulse) = &curve.pulse {
        plots.push(plot(tr_fmt!("Puls – {name}", "Pulse – {name}"), pulse));
    }
    plots
}

fn document(result: &TestReport, run: Option<&RunIdentity>) -> ReportData {
    let mut details = Table::key_values(
        tr!("Prüflauf", "Acceptance run"),
        vec![
            (tr!("Aufnahme", "Recording"), result.source.display().to_string().into(), ""),
            (tr!("Profil", "Profile"), result.profile.name.clone().into(), ""),
            (tr!("Profilrevision", "Profile revision"), result.profile.revision.clone().into(), ""),
            (tr!("Suite-Version", "Suite version"), result.suite_version.clone().into(), ""),
            (
                tr!("Triggerzeit der Aufnahme", "Recording trigger time"),
                result
                    .trigger_time
                    .as_deref()
                    .unwrap_or(tr!("nicht in der Datei enthalten", "not stored in the file"))
                    .into(),
                "",
            ),
            (tr!("Ergebnis", "Verdict"), verdict_label(result.verdict).into(), ""),
        ],
    );
    if let Some(run) = run {
        details.push(vec![tr!("Prüflauf-ID", "Run ID").into(), run.id.clone().into(), "".into()]);
    }
    if let Some(hash) = run.map(|run| &run.recording_sha256).or(result.recording_sha256.as_ref()) {
        details.push(vec![tr!("SHA-256 der Aufnahme", "Recording SHA-256").into(), hash.clone().into(), "".into()]);
    }
    details.note = result.reason.as_deref().map(reason_label);

    let mut sections = Vec::new();
    for (settings, channel) in result.profile.channels.iter().zip(&result.channels) {
        let mut section = AnalysisOutput::new(tr!("Kanäle", "Channels"), &channel.name, &channel.name);
        section.summary.push(tr_fmt!(
            "{} · Einheit erwartet: {} · vorgefunden: {}",
            "{} · Unit expected: {} · found: {}",
            verdict_label(channel.verdict),
            channel.expected_unit,
            channel.unit.as_deref().unwrap_or("–")
        ));
        if let Some(reason) = &channel.reason {
            section.summary.push(reason_label(reason));
        }
        let polarity = match settings.polarity {
            Polarity::Absolute => tr!("Betrag", "Absolute"),
            Polarity::Positive => tr!("Positiv", "Positive"),
            Polarity::Negative => tr!("Negativ", "Negative"),
        };
        let window = settings.time_window_s.map_or_else(
            || tr!("gesamte Aufnahme", "entire recording").into(),
            |[start, end]| format!("{} … {} s", report::fmt_exact(start), report::fmt_exact(end)),
        );
        section.summary.push(tr_fmt!(
            "Zeitfenster: {window} · Polarität: {polarity} · Grundwert: {} · Breitenpegel: {}",
            "Time window: {window} · polarity: {polarity} · baseline: {} · width fraction: {}",
            report::fmt_exact(settings.baseline),
            report::fmt_exact(settings.width_fraction)
        ));
        if let Some(samples) = channel.samples {
            let rate = channel.sample_rate_hz.map_or_else(|| "–".into(), report::fmt_num);
            section
                .summary
                .push(tr_fmt!("Abtastrate: {rate} Hz · {samples} Werte", "Sample rate: {rate} Hz · {samples} samples"));
        }
        section.plots = curve_plots(settings, channel);

        let mut table = Table::new(
            tr!("Grenzwerte", "Limits"),
            &[
                tr!("Kennwert", "Metric"),
                tr!("Messwert", "Measured"),
                tr!("Einheit", "Unit"),
                "Min",
                "Max",
                tr!("Ergebnis", "Verdict"),
            ],
        );
        for check in &channel.checks {
            table.push(vec![
                metric_label(check.metric).into(),
                display_number(check.measured),
                check.unit.clone().into(),
                display_number(check.minimum),
                display_number(check.maximum),
                verdict_label(check.verdict).into(),
            ]);
        }
        section.tables.push(table);
        if let Some(observation) = &channel.measured {
            let unit = channel.unit.as_deref().unwrap_or("");
            let mut observed = Table::key_values(
                tr!("Beobachtete Werte", "Observed values"),
                vec![
                    (tr!("Spitzenwert mit Vorzeichen", "Signed peak"), display_number(observation.signed_peak), unit),
                    (tr!("Zeitpunkt der Spitze", "Peak time"), display_number(observation.time_s), "s"),
                    (tr!("Pulsbreite", "Pulse width"), display_number(observation.width_s), "s"),
                    (tr!("Ladung", "Charge"), display_number(observation.charge_c), "C"),
                    ("I²t", display_number(observation.i2t_a2s), "A²s"),
                    (tr!("Minimale Spannung", "Minimum voltage"), display_number(observation.voltage_min_v), "V"),
                ],
            );
            if let Some(index) = observation.sample_index {
                observed.push(vec![tr!("Sample-Index", "Sample index").into(), index.to_string().into(), "".into()]);
            }
            section.tables.push(observed);
        }
        sections.push(section);
    }

    if !result.import_warnings.is_empty() || !result.import_notes.is_empty() {
        let mut diagnostics = AnalysisOutput::new(tr!("Datenqualität", "Data quality"), tr!("Importdiagnose", "Import diagnostics"), "");
        diagnostics
            .summary
            .extend(result.import_warnings.iter().map(|message| tr_fmt!("Warnung: {message}", "Warning: {message}")));
        diagnostics
            .summary
            .extend(result.import_notes.iter().filter(|message| !result.import_warnings.contains(message)).cloned());
        sections.push(diagnostics);
    }

    ReportData {
        meta: ReportMeta {
            title: tr!("Prüfbericht", "Acceptance report").into(),
            subtitle: verdict_label(result.verdict).into(),
            project: result.profile.name.clone(),
            ..Default::default()
        },
        sources: vec![details],
        sections,
        options: ReportOptions::default(),
    }
}
