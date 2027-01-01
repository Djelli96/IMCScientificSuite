//! Register „Bericht“: Deckblattangaben, Inhalt und Reihenfolge der übernommenen
//! Ergebnisse, Export als PDF, Word, PowerPoint, Excel und Text.

use std::{path::PathBuf, sync::Arc};

use eframe::egui::{self, RichText};

use crate::gui::app::App;
use crate::gui::source;
use crate::gui::state::{LogLevel, ResultItem};
use crate::gui::worker::Output;
use crate::report::document::{self, ReportData, ReportMeta, ReportOptions, section_title};
use crate::report::{self, AnalysisOutput, ExportFormat};

struct ReportSnapshot {
    meta: ReportMeta,
    sections: Vec<ResultItem>,
    include_sources: bool,
    include_plots: bool,
}

fn snapshot(app: &App) -> ReportSnapshot {
    ReportSnapshot {
        meta: app.state.meta.clone(),
        sections: app.state.report.clone(),
        include_sources: app.state.include_sources,
        include_plots: app.state.include_plots,
    }
}

/// Bei Ergebnissen aus mehreren Messungen nennt jede Überschrift ihre Datei.
fn titled_sections(items: Vec<ResultItem>) -> Vec<AnalysisOutput> {
    let first = items.first().map(|item| item.source.path().to_path_buf());
    let several_files = items.iter().any(|item| Some(item.source.path()) != first.as_deref());
    let names: Vec<_> = items
        .iter()
        .map(|item| {
            let name = item.source.file_name();
            let ambiguous = items
                .iter()
                .any(|other| other.source.file_name() == name && other.source.path() != item.source.path());
            if ambiguous { item.source.path().display().to_string() } else { name }
        })
        .collect();
    items
        .into_iter()
        .zip(names)
        .map(|(item, name)| {
            let mut output = Arc::unwrap_or_clone(item.output);
            if several_files {
                output.channel = if output.channel.is_empty() {
                    name
                } else {
                    format!("{} ({name})", output.channel)
                };
            }
            output
        })
        .collect()
}

fn report_data(snapshot: ReportSnapshot) -> ReportData {
    ReportData {
        meta: snapshot.meta,
        sources: if snapshot.include_sources {
            source::source_tables(snapshot.sections.iter().map(|item| item.source.as_ref()))
        } else {
            vec![]
        },
        sections: titled_sections(snapshot.sections),
        options: ReportOptions {
            include_plots: snapshot.include_plots,
            ..Default::default()
        },
    }
}

fn existing_targets(paths: &[PathBuf]) -> std::io::Result<Vec<String>> {
    let mut existing = Vec::new();
    for path in paths {
        match std::fs::symlink_metadata(path) {
            Ok(_) => existing.push(path.display().to_string()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(existing)
}

fn confirm_report_targets(app: &mut App, paths: &[PathBuf]) -> bool {
    match existing_targets(paths) {
        Ok(existing) if existing.is_empty() => true,
        Ok(existing) => super::confirm(
            tr!("Berichtsdateien überschreiben?", "Overwrite report files?"),
            &tr_fmt!(
                "Diese Dateien existieren bereits:\n\n{}",
                "These files already exist:\n\n{}",
                existing.join("\n")
            ),
        ),
        Err(error) => {
            app.state.log(
                LogLevel::Error,
                tr_fmt!("Exportziel nicht prüfbar: {error}", "Cannot check export destination: {error}"),
            );
            false
        }
    }
}

/// Dateiname aus dem Berichtstitel (ohne unter Windows verbotene Zeichen).
pub fn file_stem(title: &str) -> String {
    let s: String = title
        .chars()
        .map(|c| if r#"\/:*?"<>|"#.contains(c) || c.is_control() { '_' } else { c })
        .collect();
    let s = s.trim().trim_end_matches('.').to_string();
    if s.is_empty() { tr!("Bericht", "Report").into() } else { s }
}

fn export_one(app: &mut App, fmt: ExportFormat) {
    let stem = file_stem(&app.state.meta.title);
    let Some(path) = rfd::FileDialog::new()
        .set_title(tr_fmt!("{} speichern", "Save {}", fmt.name()))
        .add_filter(fmt.name(), &[fmt.extension()])
        .set_file_name(format!("{stem}.{}", fmt.extension()))
        .save_file()
    else {
        return;
    };
    if ExportFormat::from_path(&path) != Some(fmt) {
        app.state.log(
            LogLevel::Error,
            tr_fmt!(
                "Bitte im Dateidialog eine Datei mit der Endung .{} auswählen.",
                "Please choose a filename ending in .{} in the save dialog.",
                fmt.extension()
            ),
        );
        return;
    }
    if !confirm_report_targets(app, std::slice::from_ref(&path)) {
        return;
    }
    let (snapshot, version) = (snapshot(app), app.state.report_version());
    app.spawn(tr_fmt!("Export {}", "Export {}", fmt.name()), move || {
        let data = report_data(snapshot);
        report::export(&data, &path)?;
        Ok(Output::ReportExported { path, version })
    });
}

fn export_all(app: &mut App) {
    let Some(dir) = rfd::FileDialog::new()
        .set_title(tr!("Ordner für alle Berichtsformate", "Folder for all report formats"))
        .pick_folder()
    else {
        return;
    };
    let stem = file_stem(&app.state.meta.title);
    let p = |f: ExportFormat| -> PathBuf { dir.join(format!("{stem}.{}", f.extension())) };
    if !confirm_report_targets(app, &ExportFormat::ALL.map(p)) {
        return;
    }
    let (snapshot, version) = (snapshot(app), app.state.report_version());
    app.spawn(tr!("Export alle Formate", "Export all formats"), move || {
        let data = report_data(snapshot);
        // Diagramme nur einmal rendern und für alle Formate verwenden
        let composed = document::compose(&data)?;
        let p = |f: ExportFormat| -> PathBuf { dir.join(format!("{stem}.{}", f.extension())) };
        report::pdf::export(&data, &composed, &p(ExportFormat::Pdf))?;
        report::docx::export(&data, &composed, &p(ExportFormat::Docx))?;
        report::pptx::export(&data, &composed, &p(ExportFormat::Pptx))?;
        report::xlsx::export(&data, &composed, &p(ExportFormat::Xlsx))?;
        report::export(&data, &p(ExportFormat::Text))?;
        Ok(Output::ReportExported { path: dir, version })
    });
}

fn meta_field(ui: &mut egui::Ui, changed: &mut bool, label: &str, v: &mut String, hint: &str) {
    ui.label(label);
    *changed |= ui.add(egui::TextEdit::singleline(v).desired_width(f32::INFINITY).hint_text(hint)).changed();
    ui.end_row();
}

pub fn show(ui: &mut egui::Ui, app: &mut App) {
    egui::ScrollArea::vertical().id_salt("report-scroll").auto_shrink([false, false]).show(ui, |ui| {
        ui.heading(tr!("Bericht", "Report"));
        ui.weak(tr!(
            "Ergebnisse in den Registern mit „➕ In Bericht übernehmen“ sammeln, hier ordnen und exportieren. Microsoft Office wird dafür nicht benötigt.",
            "Use “➕ Add to report” in the analysis tabs, then arrange and export the results here. Microsoft Office is not required."
        ));
        ui.add_space(6.0);

        let mut changed = false;
        ui.columns(2, |cols| {
            let ui = &mut cols[0];
            ui.strong(tr!("Deckblatt", "Cover page"));
            egui::Grid::new("meta").num_columns(2).spacing([10.0, 4.0]).min_col_width(130.0).show(ui, |ui| {
                let m = &mut app.state.meta;
                meta_field(ui, &mut changed, tr!("Titel", "Title"), &mut m.title, tr!("Messbericht", "Measurement report"));
                meta_field(ui, &mut changed, tr!("Untertitel", "Subtitle"), &mut m.subtitle, tr!("z. B. Schwingungsmessung Antrieb", "e.g. Drive vibration measurements"));
                meta_field(ui, &mut changed, tr!("Projekt", "Project"), &mut m.project, "");
                meta_field(ui, &mut changed, tr!("Prüfling / Messobjekt", "Test specimen / measurement object"), &mut m.test_object, "");
                meta_field(ui, &mut changed, tr!("Bearbeiter", "Author"), &mut m.author, "");
                meta_field(ui, &mut changed, tr!("Firma / Abteilung", "Company / department"), &mut m.company, "");
                meta_field(ui, &mut changed, tr!("Datum", "Date"), &mut m.date, "");
                ui.label(tr!("Bemerkung", "Comment"));
                changed |= ui.add(egui::TextEdit::multiline(&mut m.comment).desired_rows(3).desired_width(f32::INFINITY)).changed();
                ui.end_row();
            });

            let ui = &mut cols[1];
            ui.strong(tr!("Optionen", "Options"));
            changed |= ui
                .checkbox(
                    &mut app.state.include_sources,
                    tr!("Datengrundlage aufnehmen (Dateien, Kanäle, Abtastraten, Skalierung)", "Include data sources (files, channels, sample rates, scaling)"),
                )
                .changed();
            changed |= ui.checkbox(&mut app.state.include_plots, tr!("Diagramme aufnehmen", "Include charts")).changed();
            ui.add_space(10.0);
            ui.strong("Export");
            let empty = app.state.report.is_empty();
            if empty {
                ui.label(RichText::new(tr!("Der Bericht ist noch leer – erst Ergebnisse übernehmen.", "The report is empty. Add some results first.")).color(egui::Color32::from_rgb(200, 130, 0)));
            }
            ui.add_enabled_ui(!empty && !app.worker.busy(), |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (fmt, icon) in [(ExportFormat::Pdf, "📕"), (ExportFormat::Docx, "📘"), (ExportFormat::Pptx, "📙"), (ExportFormat::Xlsx, "📗"), (ExportFormat::Text, "📄")] {
                        if ui.button(format!("{icon} {}", fmt.name())).clicked() {
                            export_one(app, fmt);
                        }
                    }
                });
                if ui.button(RichText::new(tr!("💾 Alle Formate in einen Ordner …", "💾 Export all formats to a folder …")).strong()).clicked() {
                    export_all(app);
                }
            });
            if app.worker.busy() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.weak(tr!("läuft …", "working …"));
                });
            }
        });

        if changed {
            app.state.report_changed();
        }

        ui.add_space(10.0);
        ui.separator();
        ui.horizontal(|ui| {
            ui.strong(tr_fmt!("Inhalt ({} Abschnitte)", "Contents (sections: {})", app.state.report.len()));
            if !app.state.report.is_empty()
                && ui.small_button(tr!("🗑 Bericht leeren", "🗑 Clear report")).clicked()
                && super::confirm(
                    tr!("Bericht leeren?", "Clear report?"),
                    tr!("Alle übernommenen Abschnitte werden aus dem Bericht entfernt.", "Remove all collected sections from the report."),
                )
            {
                app.state.report.clear();
                app.state.report_preview = None;
                app.state.log(LogLevel::Info, tr!("Bericht geleert", "Report cleared"));
            }
        });
        let n = app.state.report.len();
        let mut action: Option<(usize, i32)> = None; // (Index, -1 hoch / +1 runter / 0 entfernen)
        egui::Grid::new("report-items").striped(true).num_columns(6).spacing([12.0, 4.0]).show(ui, |ui| {
            for (i, item) in app.state.report.iter().enumerate() {
                let r = &item.output;
                ui.label(format!("{}.", i + 1));
                ui.label(RichText::new(section_title(r)).strong());
                ui.label(RichText::new(item.source.file_name()).weak())
                    .on_hover_text(item.source.path().display().to_string());
                ui.label(RichText::new(&r.section).weak());
                ui.label(tr_fmt!("{} Tab. · {} Diagr.", "Tables: {} · Charts: {}", r.tables.len(), r.plots.len()));
                ui.horizontal(|ui| {
                    if ui.add_enabled(i > 0, egui::Button::new("⬆").small()).on_hover_text(tr!("nach oben", "move up")).clicked() {
                        action = Some((i, -1));
                    }
                    if ui.add_enabled(i + 1 < n, egui::Button::new("⬇").small()).on_hover_text(tr!("nach unten", "move down")).clicked() {
                        action = Some((i, 1));
                    }
                    if ui.small_button("✖").on_hover_text(tr!("entfernen", "remove")).clicked() {
                        action = Some((i, 0));
                    }
                });
                ui.end_row();
            }
        });
        if action.is_some() {
            app.state.report_changed();
        }
        match action {
            Some((i, 0)) => {
                app.state.report.remove(i);
            }
            Some((i, -1)) => app.state.report.swap(i, i - 1),
            Some((i, _)) => app.state.report.swap(i, i + 1),
            None => {}
        }
        if n > 0 {
            ui.add_space(6.0);
            ui.weak(tr!(
                "PDF und Word fassen Abschnitte desselben Kapitels (z. B. Schwingung) zusammen; die Kapitel erscheinen in der Reihenfolge ihres ersten Abschnitts.",
                "PDF and Word group sections by chapter (e.g. Vibration), in the order each chapter first appears."
            ));
            egui::CollapsingHeader::new(tr!("Textvorschau", "Text preview")).id_salt("report-preview").show(ui, |ui| {
                if ui.add_enabled(!app.worker.busy(), egui::Button::new(tr!("Vorschau erstellen", "Generate preview"))).clicked() {
                    let snapshot = snapshot(app);
                    app.state.report_preview = None;
                    app.spawn(tr!("Textvorschau erstellen", "Generating text preview"), move || {
                        Ok(Output::ReportPreview(report::to_text(&report_data(snapshot))))
                    });
                }
                if let Some(text) = &app.state.report_preview {
                    ui.weak(tr!("Stand der letzten Vorschauerstellung", "Last generated preview"));
                    egui::ScrollArea::vertical().id_salt("report-preview-scroll").max_height(400.0).show(ui, |ui| {
                        ui.label(RichText::new(text).monospace());
                    });
                }
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{Channel, Dataset, XAxis};
    use crate::gui::state::LoadedData;

    fn load(app: &mut App, name: &str, amplitude: f64) {
        let channel = |name: &str, unit: &str| Channel {
            name: name.into(),
            unit: unit.into(),
            comment: String::new(),
            values: (0..1000).map(|i| amplitude * (i as f64 * 0.3).sin()).collect(),
            x: XAxis::Uniform { dx: 0.001, x0: 0.0 },
            x_is_time: true,
            x_unit: "s".into(),
            source_x_unit: "ms".into(),
            metadata: Default::default(),
        };
        let ds = Dataset {
            source: name.into(),
            format: "Test".into(),
            channels: vec![channel("Strom L1", "A"), channel("Unbenutzt", "V")],
            trigger_time: Some("2027-01-01T10:00:00Z".into()),
            ..Default::default()
        };
        let mut data = LoadedData::new(name.into(), ds, vec![]);
        data.import_id = app.state.files.len() as u64;
        app.state.insert_file(data, true);
    }

    fn add_result(app: &mut App) {
        app.analyze_primary("Test", vec![source::parameter("Fenster", 2.5, "s")], |s| {
            Ok(vec![crate::analysis::timedomain::time_domain(&s)])
        });
        app.finish_jobs();
        let item = app.state.results[0].clone();
        app.state.report.push(item);
        app.state.report_changed();
    }

    #[test]
    fn report_names_the_file_of_every_result_even_after_closing_it() {
        let mut app = App::for_test();
        load(&mut app, "lauf_1.raw", 1.0);
        add_result(&mut app);
        load(&mut app, "lauf_2.raw", 2.0);
        load(&mut app, "ohne_ergebnis.raw", 3.0);
        app.state.select_file(1);
        add_result(&mut app);
        app.state.close_file(0);

        let data = report_data(snapshot(&app));
        let titles: Vec<_> = data.sections.iter().map(section_title).collect();
        assert!(
            titles[0].ends_with("Strom L1 (lauf_1.raw)") && titles[1].ends_with("Strom L1 (lauf_2.raw)"),
            "{titles:?}"
        );
        let sources: Vec<_> = data.sources.iter().map(|table| table.title.as_str()).collect();
        assert_eq!(sources, ["Datengrundlage: lauf_1.raw", "Datengrundlage: lauf_2.raw"]);
        assert_eq!(data.sources[0].rows.len(), 1);
        assert!(data.sources[0].note.as_ref().unwrap().contains("2027-01-01T10:00:00Z"));
        let text = data.sections[0].tables.last().unwrap().to_text(usize::MAX);
        for expected in ["lauf_1.raw", "2027-01-01T10:00:00Z", "Strom L1", "Fenster", "2,5"] {
            assert!(text.contains(expected), "{expected}: {text}");
        }
    }

    #[test]
    fn only_an_export_of_the_current_content_counts_as_saved() {
        let mut app = App::for_test();
        load(&mut app, "lauf_1.raw", 1.0);
        assert!(!app.state.report_unsaved());
        add_result(&mut app);
        let version = app.state.report_version();
        app.state.report_changed();
        app.state.report_exported(version);
        assert!(app.state.report_unsaved());
        app.state.report_exported(app.state.report_version());
        assert!(!app.state.report_unsaved());
        app.state.report_changed();
        assert!(app.state.report_unsaved());
        app.state.report.clear();
        assert!(!app.state.report_unsaved());
    }

    #[test]
    fn stems() {
        assert_eq!(file_stem("Messung A/B: Lager?"), "Messung A_B_ Lager_");
        assert_eq!(file_stem("  "), "Bericht");
        assert_eq!(file_stem("Bericht."), "Bericht");
    }

    #[test]
    fn only_existing_exact_report_paths_are_presented_for_confirmation() {
        let dir = tempfile::tempdir().unwrap();
        let pdf = dir.path().join("Test.pdf");
        let docx = dir.path().join("Test.docx");
        let differently_named = dir.path().join("Test.txt");
        std::fs::write(&pdf, b"existing PDF").unwrap();
        std::fs::write(&differently_named, b"unrelated file").unwrap();
        assert_eq!(existing_targets(&[pdf.clone(), docx]).unwrap(), vec![pdf.display().to_string()]);
    }
}
