use std::path::PathBuf;

use eframe::egui;

use crate::{io::imc3::ChannelPreview, report::fmt_num};

pub(super) struct ImportSelection {
    pub path: PathBuf,
    pub names: Vec<String>,
    pub time_window_s: Option<(f64, f64)>,
}

pub(super) struct ImportDialog {
    pub path: PathBuf,
    rows: Vec<ChannelPreview>,
    selected: Vec<bool>,
    use_time_window: bool,
    start: f64,
    end: f64,
}

impl ImportDialog {
    pub fn new(path: PathBuf, rows: Vec<ChannelPreview>) -> Self {
        let start = rows
            .iter()
            .filter(|row| row.x_is_time)
            .filter_map(|row| row.x_start)
            .min_by(f64::total_cmp)
            .unwrap_or(0.0);
        let end = rows
            .iter()
            .filter(|row| row.x_is_time)
            .filter_map(|row| row.x_end)
            .max_by(f64::total_cmp)
            .unwrap_or(start);
        Self {
            path,
            selected: vec![true; rows.len()],
            rows,
            use_time_window: false,
            start,
            end,
        }
    }

    pub fn show(&mut self, ctx: &egui::Context) -> (bool, Option<ImportSelection>) {
        let mut open = true;
        let mut selected = None;
        egui::Window::new(tr!("IMC3-Kanäle auswählen", "Select IMC3 channels"))
            .id(egui::Id::unique("imc3-selective-import"))
            .open(&mut open)
            .default_width(620.0)
            .show(ctx, |ui| {
                ui.label(self.path.display().to_string());
                ui.horizontal(|ui| {
                    if ui.button(tr!("Alle", "All")).clicked() {
                        self.selected.fill(true);
                    }
                    if ui.button(tr!("Keine", "None")).clicked() {
                        self.selected.fill(false);
                    }
                });
                egui::ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
                    for (row, selected) in self.rows.iter().zip(&mut self.selected) {
                        ui.horizontal_wrapped(|ui| {
                            ui.checkbox(selected, &row.name);
                            ui.weak(tr_fmt!("{} Werte · {}", "{} samples · {}", row.samples, row.unit));
                            if let Some(rate) = row.sample_rate_hz {
                                ui.weak(format!("{} Hz", fmt_num(rate)));
                            }
                            if let Some((start, end)) = row.x_start.zip(row.x_end) {
                                ui.weak(format!("{} … {} {}", fmt_num(start), fmt_num(end), row.x_unit));
                            }
                        });
                    }
                });
                ui.separator();
                ui.checkbox(
                    &mut self.use_time_window,
                    tr!(
                        "Zeitfenster in Sekunden (relativ je Kanal)",
                        "Time window in seconds (relative to each channel)"
                    ),
                );
                if self.use_time_window {
                    ui.horizontal(|ui| {
                        ui.add(super::number::drag(&mut self.start).prefix(tr!("Von: ", "From: ")).speed(0.001).suffix(" s"));
                        ui.add(super::number::drag(&mut self.end).prefix(tr!("Bis: ", "To: ")).speed(0.001).suffix(" s"));
                    });
                }
                let selected_rows = || self.rows.iter().zip(&self.selected).filter(|(_, chosen)| **chosen).map(|(row, _)| row);
                let mut valid = selected_rows().next().is_some();
                if self.use_time_window {
                    if selected_rows().any(|row| !row.x_is_time) {
                        ui.label(tr!(
                            "Zeitfenster sind nur für Zeitkanäle verfügbar.",
                            "Time windows are only available for time channels."
                        ));
                        valid = false;
                    }
                    if !self.start.is_finite() || !self.end.is_finite() || self.start > self.end {
                        ui.label(tr!("Ungültiges Zeitfenster.", "Invalid time window."));
                        valid = false;
                    }
                }
                if ui
                    .add_enabled(valid, egui::Button::new(tr!("Auswahl importieren", "Import selection")))
                    .clicked()
                {
                    selected = Some(ImportSelection {
                        path: self.path.clone(),
                        names: selected_rows().map(|row| row.name.clone()).collect(),
                        time_window_s: self.use_time_window.then_some((self.start, self.end)),
                    });
                }
            });
        (open && selected.is_none(), selected)
    }
}
