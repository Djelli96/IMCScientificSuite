//! Register „Korrelation“: Korrelationsmatrix der ausgewählten Kanäle,
//! Kreuzkorrelation Haupt ↔ Zweitkanal (Zeitversatz) und Standardpaare.

use eframe::egui;

use super::{channel_pair, combo, log_err, run_tip, section};
use crate::analysis::correlation::{self, Method};
use crate::data::Channel;
use crate::gui::app::App;
use crate::gui::source::parameter;

pub fn params(ui: &mut egui::Ui, app: &mut App) {
    ui.horizontal_wrapped(|ui| {
        section(ui, "Matrix");
        combo(
            ui,
            "corr-method",
            tr!("Verfahren", "Method"),
            &mut app.state.p.corr_method,
            &Method::ALL,
            Method::name,
        );
        if run_tip(
            ui,
            tr!("Korrelationsmatrix der Auswahl", "Correlation matrix for selected channels"),
            tr!(
                "Alle links angehakten Kanäle paarweise; unterschiedliche Abtastraten und Startzeiten werden angeglichen",
                "Compare each pair of channels selected on the left, aligning different sample rates and start times"
            ),
        ) {
            matrix_action(app);
        }
    });
    ui.horizontal_wrapped(|ui| {
        section(ui, tr!("Paare", "Pairs"));
        if run_tip(
            ui,
            tr!("Kreuzkorrelation Haupt ↔ Zweit", "Cross-correlation: primary ↔ secondary"),
            tr!(
                "Ähnlichkeit in Abhängigkeit vom Zeitversatz – liefert Zeitversatz zwischen zwei Kanälen und die Phasenverschiebung bei der dominanten Frequenz",
                "Similarity versus time lag. Estimates the delay between two channels and the phase difference at the dominant frequency.",
            ),
        ) {
            run_cross_correlation(app);
        }
        if run_tip(
            ui,
            tr!("Standardpaare xl/xr, yl/yr, zl/zr", "Default pairs xl/xr, yl/yr, zl/zr"),
            tr!("Kreuzkorrelation für links/rechts-Sensorpaare, sofern die Kanäle so heißen", "Cross-correlation for left/right sensor pairs if the channels have these names"),
        ) && let Some(ds) = app.state.dataset()
        {
            const PAIRS: [(&str, &str); 3] = [("xl", "xr"), ("yl", "yr"), ("zl", "zr")];
            let is_used = |channel: &Channel| {
                let name = channel.name.trim().to_lowercase();
                PAIRS.iter().any(|(left, right)| name == *left || name == *right)
            };
            let used: Vec<_> = (0..ds.channels.len()).filter(|&i| is_used(&ds.channels[i])).collect();
            app.analyze(tr!("Standardpaare", "Default pairs"), &used, vec![], move |input| {
                let (mut outs, problems) = correlation::standard_pairs(&*input.dataset(is_used)?, &PAIRS);
                if outs.is_empty() {
                    anyhow::bail!("{}", tr_fmt!("Keine Standardpaare auswertbar: {}", "No default pairs could be analyzed: {}", problems.join("; ")));
                }
                if !problems.is_empty() {
                    outs[0].summary.push(tr_fmt!("Nicht ausgewertet: {}", "Not analyzed: {}", problems.join("; ")));
                }
                Ok(outs)
            });
        }
    });
    let names = app.state.channel_names();
    let sel: Vec<&str> = app
        .state
        .checked_indices()
        .into_iter()
        .filter_map(|i| names.get(i).map(String::as_str))
        .collect();
    let pair = (names.get(app.state.primary), names.get(app.state.secondary));
    ui.weak(tr_fmt!(
        "Matrix: {} · Paar: {} ↔ {}",
        "Matrix: {} · Pair: {} ↔ {}",
        if sel.len() >= 2 {
            sel.join(", ")
        } else {
            tr!("bitte links mindestens zwei Kanäle anhaken", "select at least two channels on the left").into()
        },
        pair.0.map(String::as_str).unwrap_or("–"),
        pair.1.map(String::as_str).unwrap_or("–")
    ));
}

fn matrix_action(app: &mut App) {
    let Some(ds) = app.state.dataset() else { return };
    let idx = app.state.checked_indices();
    if idx.len() < 2 {
        log_err(
            app,
            anyhow::anyhow!(tr!(
                "Für die Matrix links mindestens zwei Kanäle anhaken",
                "Select at least two channels on the left to calculate a matrix"
            )),
        );
        return;
    }
    let names: Vec<String> = idx.iter().filter_map(|&i| ds.channels.get(i).map(|c| c.name.clone())).collect();
    let m = app.state.p.corr_method;
    let settings = vec![parameter(tr!("Verfahren", "Method"), m.name(), "")];
    app.analyze(tr!("Korrelationsmatrix", "Correlation matrix"), &idx, settings, move |input| {
        let data = input.dataset(|channel| names.contains(&channel.name))?;
        Ok(vec![correlation::matrix(&data, &names, m)])
    });
}

pub(in crate::gui) fn run_cross_correlation(app: &mut App) {
    let Some((a, b)) = channel_pair(app) else { return };
    app.analyze(tr!("Kreuzkorrelation", "Cross-correlation"), &[a, b], vec![], move |input| {
        let (first, second) = (&input.recorded(a)?.name, &input.recorded(b)?.name);
        let data = input.dataset(|channel| channel.name == *first || channel.name == *second)?;
        Ok(vec![correlation::cross(&data, first, second)?])
    });
}
