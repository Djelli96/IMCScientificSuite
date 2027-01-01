//! Ergebnisanzeige: Kernaussagen, Tabellen (kopierbar für Excel) und Diagramme
//! einer oder mehrerer Auswertungen, mit Übernahme in den Bericht.

use std::sync::Arc;

use eframe::egui::{self, RichText};

use super::plot_view::{self, Textures};
use super::state::{AppState, LogLevel};
use crate::report::{Table, Value, document::section_title};

pub fn show(ui: &mut egui::Ui, state: &mut AppState, textures: &mut Textures) {
    if let Some(error) = &state.analysis_error {
        egui::Frame::group(ui.style())
            .stroke(egui::Stroke::new(1.0, ui.visuals().error_fg_color))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.colored_label(ui.visuals().error_fg_color, tr!("Auswertung fehlgeschlagen", "Analysis failed"));
                ui.label(error);
                if !state.results.is_empty() {
                    ui.weak(tr!(
                        "Darunter steht weiterhin das vorherige Ergebnis.",
                        "The previous result is still shown below."
                    ));
                }
            });
    }
    if state.last_analysis_job.is_some() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(if state.results.is_empty() {
                tr!("Auswertung läuft …", "Analysis running …")
            } else {
                tr!(
                    "Auswertung läuft … Bis dahin bleibt das vorherige Ergebnis sichtbar.",
                    "Analysis running … The previous result stays visible until it finishes."
                )
            });
        });
    }
    if state.results.is_empty() {
        if state.analysis_error.is_some() || state.last_analysis_job.is_some() {
            return;
        }
        ui.add_space(20.0);
        ui.weak(tr!(
            "Noch keine Ergebnisse. Kanal links wählen, Parameter einstellen und auf „Berechnen“ klicken.",
            "No results yet. Select a channel on the left, adjust the settings, and run an analysis."
        ));
        return;
    }
    let generation = state.results_id;
    let mut add: Vec<usize> = Vec::new();
    let mut add_all = false;
    if state.results.len() > 1
        && ui
            .button(tr_fmt!(
                "➕ Alle {} Ergebnisse in den Bericht",
                "➕ Add all {} results to the report",
                state.results.len()
            ))
            .clicked()
    {
        add_all = true;
    }
    for (k, item) in state.results.iter().enumerate() {
        let r = &item.output;
        let in_report = state.report.iter().any(|x| Arc::ptr_eq(&x.output, r));
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(section_title(r)).heading().strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if in_report {
                        ui.label(RichText::new(tr!("✔ im Bericht", "✔ in report")).color(egui::Color32::from_rgb(40, 140, 60)));
                    } else if ui.button(tr!("➕ In Bericht übernehmen", "➕ Add to report")).clicked() {
                        add.push(k);
                    }
                });
            });
            ui.label(RichText::new(format!("{} · {}", r.section, item.source.file_name())).weak())
                .on_hover_text(item.source.path().display().to_string());
            for s in &r.summary {
                ui.label(format!("• {s}"));
            }
            for (i, p) in r.plots.iter().enumerate() {
                ui.add_space(6.0);
                plot_view::show(ui, p, &format!("g{generation}-r{k}-p{i}"), textures, 390.0);
            }
            for (i, t) in r.tables.iter().enumerate() {
                let title = if t.title.is_empty() {
                    tr_fmt!("Tabelle {}", "Table {}", i + 1)
                } else {
                    t.title.clone()
                };
                egui::CollapsingHeader::new(RichText::new(tr_fmt!("{title} ({} Zeilen)", "{title} ({} rows)", t.rows.len())).strong())
                    .id_salt(format!("g{generation}-r{k}-t{i}"))
                    .default_open(!state.compact_results && r.plots.is_empty())
                    .show(ui, |ui| table_grid(ui, t, &format!("g{generation}-r{k}-grid{i}")));
            }
        });
        ui.add_space(8.0);
    }
    if add_all {
        add = (0..state.results.len())
            .filter(|k| !state.report.iter().any(|x| Arc::ptr_eq(&x.output, &state.results[*k].output)))
            .collect();
    }
    for k in add {
        let r = state.results[k].clone();
        state.log(
            LogLevel::Info,
            tr_fmt!("In Bericht übernommen: {}", "Added to report: {}", section_title(&r.output)),
        );
        state.report.push(r);
        state.report_changed();
    }
}

pub fn table_grid(ui: &mut egui::Ui, t: &Table, id: &str) {
    const MAX: usize = 400;
    ui.horizontal(|ui| {
        if ui.small_button(tr!("📋 Kopieren (für Excel)", "📋 Copy (for Excel)")).clicked() {
            ui.ctx().copy_text(to_tsv(t));
        }
        if let Some(n) = &t.note {
            ui.label(RichText::new(n).italics().weak());
        }
    });
    egui::ScrollArea::both()
        .id_salt(format!("{id}-scroll"))
        .max_height(320.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            egui::Grid::new(id).striped(true).spacing([14.0, 3.0]).show(ui, |ui| {
                for h in &t.headers {
                    ui.label(RichText::new(h).strong());
                }
                ui.end_row();
                for row in t.rows.iter().take(MAX) {
                    for v in row {
                        match v {
                            Value::Num(_) | Value::Int(_) => {
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(v.display()));
                            }
                            _ => {
                                ui.label(v.display());
                            }
                        }
                    }
                    ui.end_row();
                }
            });
            if t.rows.len() > MAX {
                ui.weak(tr_fmt!(
                    "… {} weitere Zeilen (vollständig über „Kopieren“ oder im Excel-Export)",
                    "… {} more rows (copy or export to Excel for all rows)",
                    t.rows.len() - MAX
                ));
            }
        });
}

/// Tabelle als Tab-getrennter Text (Einfügen in Excel), Zahlen mit Dezimalkomma.
pub fn to_tsv(t: &Table) -> String {
    let mut s = t.headers.join("\t");
    s.push('\n');
    for r in &t.rows {
        s.push_str(&r.iter().map(|v| v.display()).collect::<Vec<_>>().join("\t"));
        s.push('\n');
    }
    s
}
