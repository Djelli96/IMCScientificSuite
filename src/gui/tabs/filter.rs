//! Register „Filter & Qualität“: Filter als neuer Kanal, Datenqualität,
//! Ausreißersuche und Messunsicherheit nach GUM.

use eframe::egui;

use super::{combo, int, log_err, num, primary, run_tip, section};
use crate::analysis::uncertainty::{Distribution, TypeB};
use crate::analysis::{anomaly, quality, resampling, uncertainty};
use crate::data::{Channel, Derivation, DerivationOperation, XAxis};
use crate::dsp::decimate_minmax;
use crate::dsp::filter::{FilterKind, FilterSpec};
use crate::gui::app::App;
use crate::gui::worker::Output;
use crate::report::{AnalysisOutput, PlotSpec, Series, Table, fmt_num};

/// Lücken (NaN) linear überbrücken, damit IIR-Filter nicht „vergiftet“ werden.
/// Rückgabe: gefüllte Werte und Anzahl ersetzter Stellen.
pub fn fill_gaps(v: &[f64]) -> anyhow::Result<(Vec<f64>, usize)> {
    let good: Vec<usize> = (0..v.len()).filter(|&i| v[i].is_finite()).collect();
    anyhow::ensure!(
        good.len() >= 2,
        tr!("Zu wenige gültige Werte zum Filtern", "Too few valid samples to apply the filter")
    );
    if good.len() == v.len() {
        return Ok((v.to_vec(), 0));
    }
    let mut out = v.to_vec();
    let mut n = 0;
    for i in 0..v.len() {
        if v[i].is_finite() {
            continue;
        }
        n += 1;
        let p = good.partition_point(|&k| k < i);
        out[i] = if p == 0 {
            v[good[0]]
        } else if p >= good.len() {
            v[good[good.len() - 1]]
        } else {
            let (a, b) = (good[p - 1], good[p]);
            let w = (i - a) as f64 / (b - a) as f64;
            v[a] * (1.0 - w) + v[b] * w
        };
    }
    Ok((out, n))
}

fn rms(v: &[f64]) -> f64 {
    let f: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
    (f.iter().map(|x| x * x).sum::<f64>() / f.len().max(1) as f64).sqrt()
}

fn span(v: &[f64]) -> f64 {
    let (lo, hi) = v
        .iter()
        .filter(|x| x.is_finite())
        .fold((f64::INFINITY, f64::NEG_INFINITY), |a, x| (a.0.min(*x), a.1.max(*x)));
    hi - lo
}

/// Filtert einen Kanal und liefert den neuen Kanal samt Vergleich.
fn filter_channel(ch: &Channel, rate_override: Option<f64>, spec: &FilterSpec) -> anyhow::Result<(Channel, AnalysisOutput)> {
    crate::analysis::Signal::validate_time_axis(ch, rate_override.is_some())?;
    let fs = rate_override.or_else(|| ch.sample_rate()).ok_or_else(|| {
        anyhow::anyhow!(tr_fmt!(
            "Kanal '{}': Abtastrate unbekannt. Bitte links die manuelle Abtastrate setzen.",
            "Channel '{}': unknown sample rate. Set the manual sample rate on the left.",
            ch.name
        ))
    })?;
    anyhow::ensure!(fs.is_finite() && fs > 0.0, tr_fmt!("Ungültige Abtastrate {fs}", "Invalid sampling rate {fs}"));
    if spec.kind.uses_frequency() {
        let nyq = fs / 2.0;
        anyhow::ensure!(
            spec.f1 > 0.0 && spec.f1 < nyq,
            "{}",
            tr_fmt!(
                "Grenzfrequenz {} Hz muss zwischen 0 und fs/2 = {} Hz liegen",
                "Cutoff frequency {} Hz must be between 0 and fs/2 = {} Hz",
                fmt_num(spec.f1),
                fmt_num(nyq)
            )
        );
        if spec.kind.needs_second_freq() {
            anyhow::ensure!(
                spec.f2 > spec.f1 && spec.f2 < nyq,
                "{}",
                tr_fmt!(
                    "Obere Grenzfrequenz muss über {} Hz und unter fs/2 = {} Hz liegen",
                    "Upper cutoff must be above {} Hz and below fs/2 = {} Hz",
                    fmt_num(spec.f1),
                    fmt_num(nyq)
                )
            );
        }
    }
    let (filled, gaps) = fill_gaps(&ch.values)?;
    let mut y = spec.apply(&filled, fs)?;
    // Lücken bleiben Lücken – es werden keine Messwerte erfunden
    for (o, v) in y.iter_mut().zip(&ch.values) {
        if !v.is_finite() {
            *o = f64::NAN;
        }
    }
    let desc = spec.describe();
    // A manual rate replaces the sample intervals, including for follow-up
    // analyses of the derived channel and the comparison plot.
    let axis = if rate_override.is_some() {
        let x0 = ch.x_at(0);
        anyhow::ensure!(
            x0.is_finite() && (x0 + ch.len().saturating_sub(1) as f64 / fs).is_finite(),
            tr!("Ungültige Zeitachse", "Invalid time axis")
        );
        XAxis::Uniform { dx: fs.recip(), x0 }
    } else {
        ch.x.clone()
    };
    let mut metadata = ch.metadata.for_derived_channel(ch.x_is_time && axis == ch.x);
    metadata.derivation = Some(Derivation::new(
        vec![ch.name.clone()],
        DerivationOperation::Filter {
            spec: spec.clone(),
            sample_rate_hz: fs,
        },
    ));
    let new = Channel {
        name: tr_fmt!("{} gefiltert", "{} filtered", ch.name),
        unit: ch.unit.clone(),
        comment: tr_fmt!("gefiltert: {desc} (aus „{}“)", "filtered: {desc} (from “{}”)", ch.name),
        values: y,
        x: axis,
        x_is_time: true,
        x_unit: "s".into(),
        source_x_unit: if rate_override.is_some() { "s".into() } else { ch.source_x_unit.clone() },
        metadata,
    };
    let mut out = AnalysisOutput::new(tr!("Signalaufbereitung", "Signal conditioning"), format!("Filter: {desc}"), ch.label());
    let u = ch.unit.as_str();
    let (r0, r1) = (rms(&ch.values), rms(&new.values));
    out.tables.push(Table::key_values(
        tr!("Filterwirkung", "Filter effect"),
        vec![
            ("Filter", desc.clone().into(), ""),
            (tr!("Abtastrate", "Sample rate"), fs.into(), "Hz"),
            (tr!("Effektivwert vorher", "RMS before"), r0.into(), u),
            (tr!("Effektivwert nachher", "RMS after"), r1.into(), u),
            (tr!("Schwingbreite vorher", "Peak-to-peak before"), span(&ch.values).into(), u),
            (tr!("Schwingbreite nachher", "Peak-to-peak after"), span(&new.values).into(), u),
            (tr!("Überbrückte Lücken (NaN)", "Interpolated gaps (NaN)"), gaps.into(), tr!("Werte", "Samples")),
        ],
    ));
    out.summary.push(tr_fmt!(
        "Neuer Kanal „{}“ angelegt (steht links in der Kanalauswahl).",
        "Created channel “{}”. It is available in the channel list on the left.",
        new.name
    ));
    if r0 > 0.0 {
        out.summary.push(tr_fmt!(
            "Effektivwert {} → {} {u} ({} % bleiben erhalten).",
            "RMS {} → {} {u} ({}% of the original).",
            fmt_num(r0),
            fmt_num(r1),
            fmt_num((r1 / r0 * 1000.0).round() / 10.0)
        ));
    }
    if spec.kind.uses_frequency() {
        out.summary.push(
            tr!(
                "Nullphasig gefiltert (vorwärts und rückwärts) – keine zeitliche Verschiebung.",
                "Zero-phase filtering runs forward and backward to avoid shifting the signal in time."
            )
            .into(),
        );
    }
    if gaps > 0 {
        out.summary.push(tr_fmt!(
            "{gaps} fehlende Werte wurden zum Filtern überbrückt und bleiben im Ergebnis leer.",
            "Interpolated {gaps} missing values for filtering. The result still marks those samples as missing."
        ));
    }
    if rate_override.is_some() {
        out.summary
            .push(tr_fmt!("Abtastrate manuell überschrieben: {fs} Hz", "Sample rate manually overridden: {fs} Hz"));
    }
    let x = new.x_values();
    let (xa, ya) = decimate_minmax(&x, &ch.values, 4000);
    let (xb, yb) = decimate_minmax(&x, &new.values, 4000);
    out.plots.push(PlotSpec::xy(
        tr_fmt!("Vergleich – {}", "Comparison – {}", ch.name),
        tr!("Zeit [s]", "Time [s]"),
        if u.is_empty() { "Amplitude".to_string() } else { format!("Amplitude [{u}]") },
        vec![Series::line("Original", xa, ya), Series::line(tr!("gefiltert", "Filtered"), xb, yb)],
    ));
    Ok((new, out))
}

pub fn params(ui: &mut egui::Ui, app: &mut App) {
    ui.horizontal_wrapped(|ui| {
        section(ui, "Filter");
        let f = &mut app.state.p.filter;
        combo(ui, "filter-kind", "", &mut f.kind, &FilterKind::ALL, FilterKind::name);
        if f.kind.uses_frequency() {
            let l1 = if f.kind.needs_second_freq() {
                tr!("von", "from")
            } else {
                tr!("Grenzfrequenz", "Cutoff frequency")
            };
            num(ui, l1, &mut f.f1, 0.0001..=1e9, 0.5, "Hz");
            if f.kind.needs_second_freq() {
                num(ui, tr!("bis", "to"), &mut f.f2, 0.0001..=1e9, 0.5, "Hz");
            }
            int(ui, tr!("Ordnung", "Order"), &mut f.order, 1..=10);
            if f.kind.is_chebyshev() {
                num(ui, tr!("Welligkeit", "Ripple"), &mut f.ripple_db, 0.01..=6.0, 0.05, "dB");
            }
        } else {
            int(ui, tr!("Fensterlänge", "Window length"), &mut f.order, 3..=100_001);
            ui.label(tr!("Werte", "Samples"));
            if f.kind == FilterKind::SavitzkyGolay {
                int(ui, tr!("Polynomgrad", "Polynomial degree"), &mut f.poly, 1..=10);
            }
        }
        if run_tip(
            ui,
            tr!("Filtern → neuer Kanal", "Filter into new channel"),
            tr!(
                "Legt den gefilterten Hauptkanal als zusätzlichen Kanal an.\nDanach steht er für alle anderen Auswertungen zur Verfügung.",
                "Create a new channel from the filtered primary channel.\nIt can then be used in any analysis."
            ),
        ) {
            filter_action(app);
        }
    });
    ui.horizontal_wrapped(|ui| {
        section(ui, tr!("Zeitgitter", "Time grid"));
        let parameters = &mut app.state.p;
        ui.checkbox(
            &mut parameters.resample_to_reference,
            tr!("Raster des Zweitkanals", "Use secondary channel grid"),
        );
        if !parameters.resample_to_reference {
            num(ui, tr!("Zielrate", "Target rate"), &mut parameters.resample_rate_hz, 1e-6..=1e9, 1.0, "Hz");
        }
        num(ui, tr!("Max. Stützstellenabstand", "Maximum sample interval"), &mut parameters.resample_max_gap_s, 0.0..=1e6, 0.001, "s");
        if run_tip(
            ui,
            tr!("Neues Raster → neuer Kanal", "New time grid → new channel"),
            tr!(
                "Der Hauptkanal bleibt unverändert. Beim Heruntertakten werden regelmäßige Aufnahmeblöcke separat gefiltert. Ein Stützstellenabstand von 0 nutzt nur bekannte Segmentgrenzen und fehlende Werte.",
                "The primary channel remains unchanged. Regular acquisition blocks are filtered separately when downsampling. An interval limit of 0 uses documented segment boundaries and missing values only."
            ),
        ) {
            resampling_action(app);
        }
    });
    ui.horizontal_wrapped(|ui| {
        section(ui, tr!("Qualität", "Quality"));
        if run_tip(
            ui,
            tr!("Datenqualität prüfen", "Check data quality"),
            tr!(
                "Signal-Rausch-Abstand, Klirrfaktor, Drift, Offset, Rauschboden, Ausreißer und Übersteuerung (Clipping) mit Gesamtbewertung",
                "Signal-to-noise ratio, harmonic distortion, drift, offset, noise floor, outliers, clipping and an overall quality rating"
            ),
        ) && let Some(s) = primary(app)
        {
            app.analyze(tr!("Datenqualität", "Data quality"), move || Ok(vec![quality::quality_analysis(&s)]));
        }
        ui.separator();
        section(ui, tr!("Ausreißer", "Outliers"));
        num(
            ui,
            tr!("Erwarteter Anteil", "Expected fraction"),
            &mut app.state.p.contamination,
            0.0001..=0.5,
            0.001,
            "",
        );
        if run_tip(
            ui,
            tr!("Ausreißer suchen", "Detect outliers"),
            tr!(
                "Vergleich mehrerer Verfahren: Z-Score, robuster Z-Score, IQR, Isolation Forest, DBSCAN, LOF",
                "Compare several methods: z-score, robust z-score, IQR, Isolation Forest, DBSCAN and LOF"
            ),
        ) {
            let c = app.state.p.contamination;
            if let Some(s) = primary(app) {
                app.analyze(tr!("Ausreißer", "Outliers"), move || Ok(vec![anomaly::anomaly_analysis(&s, c)]));
            }
        }
    });
    ui.horizontal_wrapped(|ui| {
        section(ui, tr!("Messunsicherheit (GUM)", "Measurement uncertainty (GUM)"));
        ui.checkbox(&mut app.state.p.coverage_k_automatic, tr!("95 % automatisch", "Automatic 95%"));
        if !app.state.p.coverage_k_automatic {
            num(
                ui,
                tr!("Erweiterungsfaktor k", "Coverage factor k"),
                &mut app.state.p.coverage_k,
                1.0..=4.0,
                0.05,
                "",
            );
        }
        if run_tip(
            ui,
            tr!("Unsicherheit berechnen", "Calculate uncertainty"),
            tr!(
                "Typ A aus der Streuung der Messwerte, Typ B aus den Beiträgen unten (Kalibrierschein, Datenblatt …)",
                "Type A from the spread of measured values; Type B from the contributions below (calibration certificate, datasheet, etc.)"
            ),
        ) {
            let tb = app.state.p.type_b.clone();
            let k = (!app.state.p.coverage_k_automatic).then_some(app.state.p.coverage_k);
            if let Some(s) = primary(app) {
                app.analyze(tr!("Messunsicherheit", "Measurement uncertainty"), move || {
                    Ok(vec![uncertainty::gum(&s, &tb, k)?])
                });
            }
        }
    });
    egui::CollapsingHeader::new(tr_fmt!("Beiträge Typ B ({})", "Type B contributions ({})", app.state.p.type_b.len()))
        .id_salt("typeb")
        .show(ui, |ui| {
            ui.weak(tr!(
                "Halbbreite bei Rechteck/Dreieck, erweiterte Unsicherheit (k = 2) bei Normalverteilung – in der Einheit des Hauptkanals.",
                "Enter the half-width for rectangular and triangular distributions, or expanded uncertainty (k = 2) for a normal distribution, in the primary channel’s unit.",
            ));
            let mut remove = None;
            for (i, b) in app.state.p.type_b.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut b.name).desired_width(200.0));
                    ui.add(egui::DragValue::new(&mut b.half_width).range(0.0..=f64::MAX).speed(0.001).max_decimals(6));
                    combo(ui, &format!("tb-dist-{i}"), "", &mut b.distribution, &Distribution::ALL, Distribution::name);
                    if ui.small_button("✖").on_hover_text(tr!("Beitrag entfernen", "Remove contribution")).clicked() {
                        remove = Some(i);
                    }
                });
            }
            if let Some(i) = remove {
                app.state.p.type_b.remove(i);
            }
            if ui.button(tr!("➕ Beitrag", "➕ Contribution")).clicked() {
                app.state.p.type_b.push(TypeB {
                    name: tr_fmt!("Beitrag {}", "Contribution {}", app.state.p.type_b.len() + 1),
                    half_width: 0.0,
                    distribution: Distribution::Rectangular,
                });
            }
        });
}

fn filter_action(app: &mut App) {
    let Some(data) = app.state.active_data() else { return };
    let dataset = data.ds.clone();
    let index = app.state.primary;
    let Some(ch) = dataset.channels.get(index) else { return };
    let revision = data.revision.clone();
    let spec = app.state.p.filter.clone();
    let rate_override = app.state.fs_override();
    app.spawn_analysis(tr_fmt!("Filter {}", "Filter {}", ch.name), move || {
        let (channel, result) = filter_channel(&dataset.channels[index], rate_override, &spec)?;
        Ok(Output::NewChannel {
            revision,
            channel: Box::new(channel),
            result: Some(result),
        })
    });
}

fn resampling_action(app: &mut App) {
    let Some(data) = app.state.active_data() else { return };
    let dataset = data.ds.clone();
    let revision = data.revision.clone();
    let primary = app.state.primary;
    let secondary = app.state.p.resample_to_reference.then_some(app.state.secondary);
    if secondary == Some(primary) {
        log_err(
            app,
            anyhow::anyhow!(tr!("Bitte einen anderen Zweitkanal wählen", "Select a different secondary channel")),
        );
        return;
    }
    let settings = resampling::Settings {
        rate_hz: app.state.p.resample_rate_hz,
        max_gap_s: (app.state.p.resample_max_gap_s > 0.0).then_some(app.state.p.resample_max_gap_s),
    };
    app.spawn_analysis(tr!("Zeitgitter umrechnen", "Resampling time grid"), move || {
        let Some(source) = dataset.channels.get(primary) else {
            anyhow::bail!(tr!("Hauptkanal fehlt", "Primary channel not available"));
        };
        let reference = secondary
            .map(|index| {
                dataset
                    .channels
                    .get(index)
                    .ok_or_else(|| anyhow::anyhow!(tr!("Zeitreferenz fehlt", "Reference time channel not available")))
            })
            .transpose()?;
        let result = resampling::resample(source, settings, reference)?;
        let mut report = AnalysisOutput::new(tr!("Zeitgitter", "Time grid"), tr!("Resampling", "Resampling"), source.label());
        report.tables.push(Table::key_values(
            tr!("Neuer Kanal", "Derived channel"),
            vec![
                (tr!("Abtastrate", "Sample rate"), result.channel.sample_rate().unwrap_or_default().into(), "Hz"),
                (tr!("Stützstellen", "Grid points"), result.channel.len().into(), ""),
                (tr!("Fehlende Werte", "Missing samples"), result.missing_samples.into(), ""),
                (tr!("Zu kurze Filterblöcke", "Blocks too short to filter"), result.short_blocks.into(), ""),
            ],
        ));
        if let Some(cutoff) = result.antialias_cutoff_hz {
            report
                .summary
                .push(tr_fmt!("Anti-Aliasing-Tiefpass: {} Hz.", "Anti-aliasing low-pass: {} Hz.", fmt_num(cutoff)));
        }
        if result.assumed_shared_clock {
            report.summary.push(
                tr!(
                    "Ohne Kanaltrigger wurde ein gemeinsamer relativer Zeitbezug angenommen. Keine Synchronisation nachgewiesen.",
                    "Without recorded channel triggers, a shared relative clock was assumed. Synchronization is not verified."
                )
                .into(),
            );
        }
        Ok(Output::NewChannel {
            revision,
            channel: Box::new(result.channel),
            result: Some(report),
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::locale::Language;

    #[test]
    fn manual_filter_rate_applies_to_the_channel_and_both_plot_series() {
        let mut ch = Channel {
            name: "U".into(),
            unit: "V".into(),
            comment: String::new(),
            values: vec![0.0, 1.0, 2.0, 3.0, 4.0],
            x: XAxis::Explicit(vec![2.0, 2.5, 3.0, 8.0, 8.5]),
            x_is_time: true,
            x_unit: "s".into(),
            source_x_unit: "ms".into(),
            metadata: Default::default(),
        };
        ch.metadata.segments.push(crate::data::Segment {
            start: 3,
            len: 2,
            x0: 8.0,
            add_time: 0.0,
        });
        let spec = FilterSpec {
            kind: FilterKind::MovingAverage,
            order: 3,
            ..Default::default()
        };
        assert!(filter_channel(&ch, None, &spec).is_err());
        let (new, report) = filter_channel(&ch, Some(4.0), &spec).unwrap();
        let expected = [2.0, 2.25, 2.5, 2.75, 3.0];
        assert_eq!(new.sample_rate(), Some(4.0));
        assert_eq!(new.x_values(), expected);
        assert_eq!(ch.x_at(3), 8.0);
        assert!(new.metadata.segments.is_empty());
        let PlotSpec::Xy { series, .. } = &report.plots[0] else { panic!() };
        assert_eq!(series[0].x, expected);
        assert_eq!(series[1].x, expected);
    }

    #[test]
    fn gaps_are_bridged_and_restored() {
        let (f, n) = fill_gaps(&[1.0, f64::NAN, 3.0, f64::NAN]).unwrap();
        assert_eq!(n, 2);
        assert_eq!(f, vec![1.0, 2.0, 3.0, 3.0]);

        let fs = 1000.0;
        let mut v: Vec<f64> = (0..2000)
            .map(|i| (2.0 * std::f64::consts::PI * 5.0 * i as f64 / fs).sin() + 0.5 * (2.0 * std::f64::consts::PI * 200.0 * i as f64 / fs).sin())
            .collect();
        v[500] = f64::NAN;
        let mut ch = Channel {
            name: "a".into(),
            unit: "V".into(),
            comment: String::new(),
            values: v,
            x: XAxis::Uniform { dx: 1.0 / fs, x0: 0.0 },
            x_is_time: true,
            x_unit: "s".into(),
            source_x_unit: "ms".into(),
            metadata: Default::default(),
        };
        ch.metadata.group = 9;
        ch.metadata.trigger_time = Some("2026-12-07T10:00:00.250Z".into());
        ch.metadata.segments.push(crate::data::Segment {
            start: 0,
            len: ch.len(),
            x0: 0.0,
            add_time: 0.0,
        });
        ch.metadata.properties.insert("factor".into(), "1000".into());
        let spec = FilterSpec {
            kind: FilterKind::ButterLowpass,
            f1: 20.0,
            ..Default::default()
        };
        let (new, out) = filter_channel(&ch, None, &spec).unwrap();
        assert_eq!(new.metadata.trigger_time, ch.metadata.trigger_time);
        assert_eq!(new.metadata.group, 9);
        assert_eq!(new.metadata.segments.len(), 1);
        assert!(new.metadata.properties.is_empty());
        assert!(new.values[500].is_nan());
        assert!(new.values.iter().enumerate().all(|(i, v)| i == 500 || v.is_finite()));
        // 200-Hz-Anteil entfernt: RMS ≈ 1/√2
        let r = rms(&new.values[200..1800]);
        assert!((r - std::f64::consts::FRAC_1_SQRT_2).abs() < 0.02, "rms {r}");
        assert!(new.is_derived());
        assert_eq!(out.plots.len(), 1);
        assert_eq!(out.tables[0].title, "Filterwirkung");

        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    Language::English.set();
                    let (new, out) = filter_channel(&ch, None, &spec).unwrap();
                    assert!(new.is_derived());
                    assert_eq!(new.name, "a filtered");
                    assert_eq!(out.tables[0].title, "Filter effect");
                })
                .join()
                .unwrap();
        });
        assert!(filter_channel(&ch, None, &FilterSpec { f1: 600.0, ..spec }).is_err());
    }
}
