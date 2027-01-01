//! egui-Oberfläche von Didi's Scientific IMC Suite.
//!
//! * [`app`]       – Hauptfenster, Leisten, Hintergrundjobs
//! * [`state`]     – Zustand (Dateien, Auswahl, Parameter, Bericht)
//! * [`worker`]    – Threads für Import, Analyse, Export
//! * [`tabs`]      – Register (Daten, Zeitbereich, Frequenz, …, Bericht)
//! * [`results`]   – Ergebnisanzeige mit Übernahme in den Bericht
//! * [`plot_view`] – interaktive Diagramme

mod acceptance;
mod app;
mod curve;
mod lod;
mod number;
mod plot_view;
mod preview;
mod results;
mod selective_import;
mod showcase;
mod source;
mod state;
#[cfg(windows)]
mod studio;
mod tabs;
mod worker;

use std::sync::Arc;

use eframe::egui;

use crate::APP_NAME;

/// Programmsymbol: stilisierte Schwingung auf blauem Grund (wird zur Laufzeit erzeugt).
fn icon() -> egui::IconData {
    let n = 64usize;
    let mut rgba = vec![0u8; n * n * 4];
    for y in 0..n {
        for x in 0..n {
            let i = (y * n + x) * 4;
            // abgerundetes Quadrat
            let (dx, dy) = ((x as f32 - 31.5).abs() - 22.0, (y as f32 - 31.5).abs() - 22.0);
            let d = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt() - 9.0;
            if d > 0.5 {
                continue;
            }
            let (mut r, mut g, mut b) = (28u8, 77u8, 133u8);
            let t = x as f32 / n as f32;
            let wave = 32.0 - 14.0 * (t * 2.0 * std::f32::consts::PI * 2.0).sin() * (1.0 - (t - 0.5).abs());
            if (y as f32 - wave).abs() < 2.6 && (8..56).contains(&x) {
                (r, g, b) = (255, 255, 255);
            }
            rgba[i..i + 4].copy_from_slice(&[r, g, b, 255]);
        }
    }
    egui::IconData {
        rgba,
        width: n as u32,
        height: n as u32,
    }
}

pub fn run() -> eframe::Result {
    let options = eframe::NativeOptions {
        renderer: if std::env::var("SUITE_RENDERER").as_deref() == Ok("wgpu") {
            eframe::Renderer::Wgpu
        } else {
            // Umgeht Darstellungsflackern beim Neuzeichnen der Wgpu-Oberfläche unter Windows.
            eframe::Renderer::Glow
        },
        viewport: egui::ViewportBuilder::default()
            .with_title(APP_NAME)
            .with_inner_size([1480.0, 940.0])
            .with_min_inner_size([960.0, 600.0])
            .with_icon(Arc::new(icon()))
            .with_drag_and_drop(true),
        ..Default::default()
    };
    eframe::run_native(APP_NAME, options, Box::new(|cc| Ok(Box::new(app::App::new(cc)))))
}
