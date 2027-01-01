//! Measurement workspace: curves first, import details and export on demand.
mod acquisition;

use crate::data::{Channel, Dataset};
use crate::gui::{app::App, curve, number, state::LogLevel, worker::Output};
use crate::io::export::{self, ExportOptions};
use crate::report::fmt_num;
use eframe::egui;
use std::path::Path;
use std::sync::Arc;

const TIME_UNITS: [(&str, f64); 7] = [
    ("s", 1.0),
    ("ms", 1e-3),
    ("µs", 1e-6),
    ("ns", 1e-9),
    ("min", 60.0),
    ("h", 3600.0),
    ("d", 86400.0),
];

pub fn show(ui: &mut egui::Ui, app: &mut App) {
    let Some(active) = app.state.active else {
        super::no_data(ui, app);
        return;
    };
    egui::ScrollArea::vertical()
        .id_salt("measurement-workspace")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let ds = app.state.files[active].ds.clone();
            let plot_group = app.state.files[active].import_id;
            app.curve_cache.select(&app.state.files[active].revision);
            ui.horizontal(|ui| {
                ui.heading(app.state.files[active].path.file_name().unwrap_or_default().to_string_lossy());
                ui.weak(format!("{} · {} {}", ds.format, ds.channels.len(), tr!("Kanäle", "channels")));
            });
            import_warnings(ui, &ds.metadata.import_warnings);
            let p = &mut app.state.p;
            curve::toolbar(ui, &mut p.curve_view, &mut p.show_measured_peak, &mut p.peak_in_view);
            ui.add_space(6.0);
            let selected = app.state.checked_indices();
            let mut groups = Vec::<Vec<curve::PlotChannel<'_>>>::new();
            for &i in selected.iter().take(32) {
                let Some(ch) = ds.channels.get(i) else {
                    continue;
                };
                let plot_channel = (i, ch);
                if app.state.p.curve_view.overlay
                    && let Some(group) = groups
                        .iter_mut()
                        .find(|g| g[0].1.unit == ch.unit && g[0].1.x_unit == ch.x_unit && g[0].1.x_is_time == ch.x_is_time)
                {
                    group.push(plot_channel);
                } else {
                    groups.push(vec![plot_channel]);
                }
            }
            let height = if groups.len() == 1 {
                (ui.available_height() - 105.0).clamp(360.0, 720.0)
            } else {
                290.0
            };
            for channels in &groups {
                ui.horizontal(|ui| {
                    ui.strong(channels.iter().map(|(_, channel)| channel.name.as_str()).collect::<Vec<_>>().join(" · "));
                });
                let p = &mut app.state.p;
                curve::show(
                    ui,
                    &mut app.curve_cache,
                    channels,
                    &format!("curve-{plot_group}-{}", channels[0].0),
                    &mut p.curve_view,
                    p.show_measured_peak,
                    p.peak_in_view,
                    p.pulse_mode,
                    height,
                );
                ui.add_space(10.0);
            }
            if selected.len() > 32 {
                ui.weak(tr!(
                    "Es werden die ersten 32 ausgewählten Kanäle dargestellt.",
                    "The first 32 selected channels are shown."
                ));
            }
            ui.add_space(6.0);
            egui::CollapsingHeader::new(tr!("Kanäle und Dateiinformationen", "Channels and file information")).show(ui, |ui| {
                let path = &app.state.files[active].path;
                ui.label(path.display().to_string());
                if ds.source != *path && !ds.source.as_os_str().is_empty() {
                    ui.weak(tr_fmt!("Ursprüngliche Quelle: {}", "Original source: {}", ds.source.display()));
                }
                if let Some(t) = &ds.trigger_time {
                    ui.label(format!("Trigger: {t}"));
                }
                egui::ScrollArea::horizontal().id_salt("channel-table").show(ui, |ui| {
                    egui::Grid::new("measurement-channels").striped(true).spacing([14.0, 4.0]).show(ui, |ui| {
                        for h in [
                            tr!("Kanal", "Channel"),
                            tr!("Einheit", "Unit"),
                            tr!("Werte", "Samples"),
                            tr!("Abtastrate", "Sample rate"),
                            tr!("Start", "Start"),
                            tr!("Spanne", "Span"),
                            "Min",
                            "Max",
                        ] {
                            ui.strong(h);
                        }
                        ui.end_row();
                        for (index, ch) in ds.channels.iter().enumerate() {
                            let stats = app.curve_cache.statistics(index, ch);
                            ui.label(&ch.name).on_hover_text(&ch.comment);
                            ui.label(&ch.unit);
                            ui.label(ch.len().to_string());
                            ui.label(stats.sample_rate.map(|f| format!("{} Hz", fmt_num(f))).unwrap_or_else(|| "–".into()));
                            ui.label(crate::analysis::pulse::time_label(ch.x_at(0)));
                            ui.label(fmt_num(ch.duration()));
                            ui.label(fmt_num(stats.min));
                            ui.label(fmt_num(stats.max));
                            ui.end_row();
                        }
                    });
                });
            });
            if app.state.files[active].table.is_some() {
                egui::CollapsingHeader::new(tr!("Zeitachse des Tabellenimports", "Table import time axis")).show(ui, |ui| {
                    let mut convert = false;
                    let data = &mut app.state.files[active];
                    let table = data.table.as_ref().unwrap();
                    let cfg = &mut data.table_cfg;
                    ui.horizontal_wrapped(|ui| {
                        ui.label(tr!("Zeitspalte", "Time column"));
                        egui::ComboBox::from_id_salt("time-column")
                            .selected_text(
                                cfg.time_column
                                    .and_then(|i| table.headers.get(i).cloned())
                                    .unwrap_or_else(|| tr!("Feste Abtastrate", "Fixed sample rate").into()),
                            )
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut cfg.time_column, None, tr!("Feste Abtastrate", "Fixed sample rate"));
                                for (i, h) in table.headers.iter().enumerate() {
                                    if ui.selectable_value(&mut cfg.time_column, Some(i), h).changed()
                                        && let Some((_, factor)) = table.column_time_unit(i)
                                    {
                                        cfg.time_unit_seconds = factor;
                                    }
                                }
                            });
                        if cfg.time_column.is_some() {
                            egui::ComboBox::from_id_salt("time-unit")
                                .selected_text(
                                    TIME_UNITS
                                        .iter()
                                        .find(|(_, v)| (*v - cfg.time_unit_seconds).abs() < 1e-15)
                                        .map(|(n, _)| *n)
                                        .unwrap_or("?"),
                                )
                                .show_ui(ui, |ui| {
                                    for (n, v) in TIME_UNITS {
                                        ui.selectable_value(&mut cfg.time_unit_seconds, v, n);
                                    }
                                });
                        } else {
                            ui.add(number::drag(&mut cfg.fallback_rate).range(0.001..=1e9).suffix(" Hz"));
                        }
                        convert = ui.button(tr!("Übernehmen", "Apply")).clicked();
                    });
                    if convert {
                        let (revision, table, config) = (data.revision.clone(), table.clone(), cfg.clone());
                        let source = ds.source.clone();
                        app.spawn(tr!("Tabellenzeitachse umrechnen", "Converting table time axis"), move || {
                            let mut dataset = table.to_dataset(&config)?;
                            dataset.source = source;
                            Ok(Output::TableConverted {
                                revision,
                                config,
                                dataset: Box::new(dataset),
                            })
                        });
                    }
                });
                app.state.sync_selection();
            }
            egui::CollapsingHeader::new(tr!("Metadaten und Importhinweise", "Metadata and import notes")).show(ui, |ui| {
                if ui.button(tr!("Metadaten als JSON kopieren", "Copy metadata as JSON")).clicked() {
                    match serde_json::to_string_pretty(&crate::io::export::metadata_json(&ds)) {
                        Ok(json) => ui.ctx().copy_text(json),
                        Err(error) => app.state.log(LogLevel::Error, error.to_string()),
                    }
                }
                if !ds.metadata.origin.is_empty() {
                    ui.label(&ds.metadata.origin);
                }
                for g in ds.metadata.groups.values() {
                    ui.label(format!("{}: {}", g.name, g.comment));
                }
                for t in &ds.metadata.texts {
                    ui.label(format!("{}: {} {}", t.name, t.text, t.comment));
                }
                for v in &ds.metadata.single_values {
                    ui.label(format!("{}: {} {} ({})", v.name, fmt_num(v.value), v.unit, v.comment));
                }
                for n in &ds.notes {
                    ui.label(n);
                }
                if ds.channels.iter().any(|c| c.metadata.segments.len() > 1)
                    && ui
                        .button(tr!(
                            "Aufnahmesegmente als einzelne Kanäle anzeigen",
                            "Show acquisition segments as separate channels"
                        ))
                        .clicked()
                {
                    let mut added = Vec::new();
                    let mut errors = Vec::new();
                    for ch in &ds.channels {
                        if ch.metadata.segments.len() > 1 {
                            for k in 0..ch.metadata.segments.len() {
                                match ch.extract_segment(k) {
                                    Ok(c) if ds.find(&c.name).is_none() => added.push(c),
                                    Ok(_) => {}
                                    Err(e) => errors.push(format!("{e:#}")),
                                }
                            }
                        }
                    }
                    let data = &mut app.state.files[active];
                    data.extend_channels(added);
                    app.state.sync_selection();
                    for e in errors {
                        app.state.log(LogLevel::Error, e);
                    }
                }
                for ch in &ds.channels {
                    if let Some(derivation) = &ch.metadata.derivation {
                        ui.label(tr_fmt!(
                            "{} – berechnet aus: {}",
                            "{} – derived from: {}",
                            ch.name,
                            derivation.inputs.join(", ")
                        ));
                    }
                    if ch.metadata.complex.is_some() {
                        ui.label(tr_fmt!(
                            "Komplexer Kanal: {} (zweite Komponente bleibt in RAW/JSON/HDF5/Parquet erhalten)",
                            "Complex channel: {} (second component retained in RAW/JSON/HDF5/Parquet)",
                            ch.name
                        ));
                    }
                }
                if ds.channels.iter().any(|c| c.metadata.complex.is_some())
                    && ui
                        .button(tr!(
                            "Komplexe Komponenten als eigene Kanäle anzeigen",
                            "Show complex components as separate channels"
                        ))
                        .clicked()
                {
                    let mut added = Vec::new();
                    for ch in &ds.channels {
                        if let Some(c) = &ch.metadata.complex {
                            let mut aux = ch.clone();
                            aux.name = format!("{} / {}", ch.name, if c.field_type == 4 { "Im" } else { "Phase" });
                            if ds.find(&aux.name).is_some() {
                                continue;
                            }
                            aux.unit = c.unit.clone();
                            aux.values = c.values.clone();
                            aux.comment = tr_fmt!("berechnet: zweite Komponente von {}", "calculated: second component of {}", ch.name);
                            aux.metadata = ch.metadata.for_derived_channel(true);
                            aux.metadata.derivation = Some(crate::data::Derivation::new(
                                vec![ch.name.clone()],
                                crate::data::DerivationOperation::ComplexComponent { field_type: c.field_type },
                            ));
                            added.push(aux);
                        }
                    }
                    let data = &mut app.state.files[active];
                    data.extend_channels(added);
                    app.state.sync_selection();
                }
            });
            acquisition::show(ui, &ds);
            export_controls(ui, app, &ds);
            if ds.channels.iter().any(Channel::is_derived)
                && ui.small_button(tr!("Berechnete Kanäle entfernen", "Remove derived channels")).clicked()
                && super::confirm(
                    tr!("Berechnete Kanäle entfernen?", "Remove derived channels?"),
                    tr!(
                        "Alle berechneten Kanäle der aktuellen Messung werden entfernt.",
                        "Remove all derived channels from the current measurement."
                    ),
                )
            {
                app.state.remove_derived_channels();
            }
        });
}

/// Warnungen wie fehlende Skalierung oder abgeschnittene Daten stehen sichtbar über den Kurven.
fn import_warnings(ui: &mut egui::Ui, warnings: &[String]) {
    const SHOWN: usize = 3;
    if warnings.is_empty() {
        return;
    }
    let color = ui.visuals().warn_fg_color;
    egui::Frame::new()
        .stroke(egui::Stroke::new(1.0, color))
        .corner_radius(4.0)
        .inner_margin(6.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.colored_label(
                color,
                if warnings.len() == 1 {
                    tr!(
                        "⚠ 1 Importwarnung – Messwerte vor der Auswertung prüfen",
                        "⚠ 1 import warning – check the samples before analysis"
                    )
                    .to_string()
                } else {
                    tr_fmt!(
                        "⚠ {} Importwarnungen – Messwerte vor der Auswertung prüfen",
                        "⚠ {} import warnings – check the samples before analysis",
                        warnings.len()
                    )
                },
            );
            for warning in warnings.iter().take(SHOWN) {
                ui.label(warning);
            }
            if warnings.len() > SHOWN {
                egui::CollapsingHeader::new(tr_fmt!("{} weitere", "{} more", warnings.len() - SHOWN))
                    .id_salt("import-warnings")
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical().id_salt("import-warning-rows").max_height(160.0).show(ui, |ui| {
                            for warning in &warnings[SHOWN..] {
                                ui.label(warning);
                            }
                        });
                    });
            }
        });
    ui.add_space(4.0);
}

fn export_controls(ui: &mut egui::Ui, app: &mut App, ds: &Arc<Dataset>) {
    egui::CollapsingHeader::new(tr!("Messdaten exportieren", "Export measurement data"))
        .default_open(false)
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(
                    &mut app.state.p.export_all_files,
                    tr!("Alle geladenen Dateien zusammenführen", "Combine all loaded files"),
                );
                if ui
                    .checkbox(
                        &mut app.state.p.export_absolute_time,
                        tr!("Absolute Zeitstempel (CSV/TSV)", "Absolute timestamps (CSV/TSV)"),
                    )
                    .changed()
                    && app.state.p.export_absolute_time
                {
                    app.state.p.export_zero_x = false;
                }
                if ui
                    .checkbox(
                        &mut app.state.p.export_zero_x,
                        tr!("X bei null beginnen lassen (CSV/TSV)", "Start X at zero (CSV/TSV)"),
                    )
                    .changed()
                    && app.state.p.export_zero_x
                {
                    app.state.p.export_absolute_time = false;
                }
                egui::ComboBox::from_id_salt("export-separator")
                    .selected_text(format!("CSV: {}", app.state.p.export_delimiter))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut app.state.p.export_delimiter, ';', ";");
                        ui.selectable_value(&mut app.state.p.export_delimiter, ',', ",");
                        ui.selectable_value(&mut app.state.p.export_delimiter, '\t', "Tab");
                        ui.selectable_value(&mut app.state.p.export_delimiter, '|', "|");
                    });
            });
            ui.horizontal_wrapped(|ui| {
                for (label, extension) in [
                    ("CSV", "csv"),
                    ("TSV", "tsv"),
                    ("JSON", "json"),
                    ("HDF5", "h5"),
                    ("Parquet", "parquet"),
                    ("IMC RAW", "raw"),
                    ("Excel", "xlsx"),
                ] {
                    if ui.button(label).clicked()
                        && let Some(path) = rfd::FileDialog::new()
                            .set_title(tr!("Messdaten speichern", "Save measurements"))
                            .add_filter(label, &[extension])
                            .set_file_name(tr_fmt!("Messdaten.{extension}", "Measurements.{extension}"))
                            .save_file()
                    {
                        let files: Vec<_> = if app.state.p.export_all_files {
                            app.state.files.iter().map(|f| f.ds.clone()).collect()
                        } else {
                            vec![ds.clone()]
                        };
                        let sources: Vec<_> = app.state.files.iter().flat_map(|file| [file.path.clone(), file.ds.source.clone()]).collect();
                        let options = ExportOptions {
                            delimiter: app.state.p.export_delimiter,
                            absolute_time: app.state.p.export_absolute_time,
                            zero_x_offset: app.state.p.export_zero_x,
                        };
                        app.spawn(tr!("Messdaten exportieren", "Export measurements"), move || {
                            for source in sources {
                                export::ensure_output_is_not_source(&source, &path)?;
                            }
                            export_measurements(&files, &path, &options)?;
                            Ok(Output::Exported(path))
                        });
                    }
                }
            });
        });
}

fn export_measurements(files: &[Arc<Dataset>], path: &Path, options: &ExportOptions) -> anyhow::Result<()> {
    match files {
        [] => anyhow::bail!(tr!("Keine Datei geladen", "No file loaded")),
        [file] => export::write_dataset(file, path, options),
        _ => export::write_dataset(&export::combine_datasets(files)?, path, options),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_measurement_export_preserves_original_source_trigger_and_group_ids() {
        let mut data = Dataset {
            source: "original.raw".into(),
            format: "IMC RAW".into(),
            trigger_time: Some("2026-03-16T12:00:00Z".into()),
            ..Default::default()
        };
        data.metadata.groups.insert(
            42,
            crate::data::GroupInfo {
                name: "Sensor".into(),
                ..Default::default()
            },
        );
        data.channels.push(Channel {
            name: "U".into(),
            unit: "V".into(),
            comment: String::new(),
            values: vec![1.0, 3.0],
            x: crate::data::XAxis::Uniform { dx: 0.1, x0: 0.0 },
            x_is_time: true,
            x_unit: "s".into(),
            source_x_unit: "ms".into(),
            metadata: crate::data::ChannelMetadata {
                group: 42,
                ..Default::default()
            },
        });
        let data = Arc::new(data);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("export.json");
        export_measurements(std::slice::from_ref(&data), &path, &ExportOptions::default()).unwrap();
        let result = export::read_json(&path).unwrap();
        assert_eq!(result.source, data.source);
        assert_eq!(result.format, data.format);
        assert_eq!(result.trigger_time, data.trigger_time);
        assert_eq!(result.metadata.groups[&42].name, "Sensor");
        assert_eq!(result.channels[0].metadata.group, 42);

        export_measurements(&[data.clone(), data], &path, &ExportOptions::default()).unwrap();
        let combined = export::read_json(&path).unwrap();
        assert_eq!(combined.channels.len(), 2);
        assert_ne!(combined.channels[0].name, combined.channels[1].name);
    }
}
