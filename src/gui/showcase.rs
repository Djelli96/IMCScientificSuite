//! Automatische Bildschirmfotos für README/Doku.
//!
//! Start mit gesetzter Umgebungsvariable:
//!
//! ```text
//! SUITE_SCREENSHOTS=docs/screenshots  scientific_suite
//! ```
//!
//! Die App lädt die Beispielmessung, rechnet je Register typische Analysen, speichert
//! ein PNG pro Register und beendet sich. Ohne die Variable hat das Modul keine Wirkung.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context as _, Result};
use eframe::egui;

use super::app::App;
use super::source::AnalysisContext;
use super::state::{LoadedData, ResultItem, Tab};
use crate::analysis::vibration::{BearingGeometry, SpeedSource};
use crate::analysis::{Signal, electrical, fatigue, frequency, norms, statistics, timefreq, vibration};
use crate::data::align_pair_with_time;
use crate::demo;
use crate::report::AnalysisOutput;

const SHOTS: [&str; 8] = [
    "01_daten",
    "02_schwingung",
    "03_strom_spannung",
    "04_frequenz",
    "05_mechanik",
    "06_bericht",
    "07_stromstoss",
    "08_powercurve",
];
/// Frames, die vor dem Foto gewartet werden (Layout, Texturen, Diagrammgrenzen)
const SETTLE_FRAMES: u32 = 12;

pub struct Showcase {
    dir: PathBuf,
    step: usize,
    frames: u32,
    pending: Option<Arc<AtomicBool>>,
}

impl Showcase {
    pub fn from_env() -> Option<Self> {
        let dir = PathBuf::from(std::env::var_os("SUITE_SCREENSHOTS")?);
        std::fs::create_dir_all(&dir).ok()?;
        Some(Self {
            dir,
            step: 0,
            frames: 0,
            pending: None,
        })
    }
}

fn idx(app: &App, name: &str) -> usize {
    app.state
        .active_data()
        .and_then(|d| d.ds.channels.iter().position(|c| c.name == name))
        .unwrap_or(0)
}

fn sig(app: &App, name: &str) -> Result<Signal> {
    let d = app.state.active_data().context("keine Datei")?;
    Signal::from_channel(d.ds.find(name).context("Kanal fehlt")?, None)
}

fn pair(app: &App, a: &str, b: &str) -> Result<(Signal, Signal)> {
    let d = app.state.active_data().context("keine Datei")?;
    let (ca, cb) = (d.ds.find(a).context("Kanal fehlt")?, d.ds.find(b).context("Kanal fehlt")?);
    let (va, vb, fs, t0) = align_pair_with_time(ca, cb)?;
    let mk = |c: &crate::data::Channel, v| Signal {
        name: c.name.clone(),
        unit: c.unit.clone(),
        values: v,
        fs,
        t0,
        processing: None,
    };
    Ok((mk(ca, va), mk(cb, vb)))
}

/// Herkunft für direkt berechnete Ergebnisse, bezogen auf die aktuelle Kanalauswahl.
fn context(app: &App) -> Option<AnalysisContext> {
    Some(AnalysisContext::new(
        app.state.active_data()?,
        app.state.analysis_input()?,
        &[app.state.primary],
        vec![],
    ))
}

fn show(app: &mut App, tab: Tab, mut results: Vec<AnalysisOutput>) {
    let Some(source) = context(app).map(|context| context.document(&mut results)) else {
        return;
    };
    app.state.tab = tab;
    app.state.set_results(results, &source);
    app.textures.clear();
}

/// Bereitet Register `step` vor.
fn prepare(app: &mut App, step: usize) -> Result<()> {
    match step {
        0 => {
            app.state.compact_results = true;
            app.state.files.push(LoadedData::demo()?);
            app.state.active = Some(0);
            app.state.sync_selection();
            app.state.primary = idx(app, "Beschleunigung Lager");
            app.state.secondary = idx(app, "Tacho");
            for n in ["Beschleunigung Lager", "Spannung L1", "Dehnung DMS1", "Temperatur Lager"] {
                let i = idx(app, n);
                app.state.checked[i] = true;
            }
            app.state.tab = Tab::Data;
        }
        1 => {
            let acc = sig(app, "Beschleunigung Lager")?;
            let p = &mut app.state.p;
            p.use_bearing = true;
            p.shaft_rpm = demo::DEMO_SHAFT_HZ * 60.0;
            p.bearing_z = demo::DEMO_BALLS;
            p.bearing_d = demo::DEMO_BALL_D;
            p.bearing_dp = demo::DEMO_PITCH_D;
            let bearing = BearingGeometry {
                rolling_elements: demo::DEMO_BALLS,
                ball_diameter: demo::DEMO_BALL_D,
                pitch_diameter: demo::DEMO_PITCH_D,
                contact_angle_deg: 0.0,
            };
            let r = vec![
                vibration::envelope_spectrum(&acc, (2000.0, 5000.0), Some(demo::DEMO_SHAFT_HZ), Some(bearing))?,
                norms::iso_10816(&acc, norms::MachineClass::Iso10816_3Group2Rigid, 10.0)?,
            ];
            show(app, Tab::Vibration, r);
        }
        2 => {
            app.state.primary = idx(app, "Spannung L1");
            app.state.secondary = idx(app, "Strom L1");
            let (u, i) = pair(app, "Spannung L1", "Strom L1")?;
            let r = vec![electrical::power_analysis(&u, &i)?, electrical::ac_analysis(&i, 50)?];
            show(app, Tab::Electrical, r);
        }
        3 => {
            app.state.primary = idx(app, "Beschleunigung Lager");
            let acc = sig(app, "Beschleunigung Lager")?;
            let r = vec![
                timefreq::spectrogram(&acc, 1024, 50.0),
                frequency::fft_analysis(&acc, crate::dsp::window::Window::Hann, 5)?,
            ];
            show(app, Tab::Frequency, r);
        }
        4 => {
            app.state.primary = idx(app, "Dehnung DMS1");
            app.state.p.use_sn = true;
            let s = sig(app, "Dehnung DMS1")?;
            let r = vec![fatigue::rainflow_analysis(&s, 32, Some(app.state.p.sn))];
            show(app, Tab::Mechanics, r);
        }
        5 => {
            let acc = sig(app, "Beschleunigung Lager")?;
            let tacho = pair(app, "Beschleunigung Lager", "Tacho")?.1;
            let sigs = ["Beschleunigung Lager", "Spannung L1", "Strom L1", "Dehnung DMS1", "Temperatur Lager"]
                .map(|n| sig(app, n))
                .into_iter()
                .collect::<Result<Vec<_>>>()?;
            let (u, i) = pair(app, "Spannung L1", "Strom L1")?;
            let source = context(app).context("keine Datei")?.document(&mut []);
            app.state.report = vec![
                statistics::statistics_table(&sigs),
                norms::iso_10816(&acc, norms::MachineClass::Iso10816_3Group2Rigid, 10.0)?,
                vibration::order_analysis(
                    &acc,
                    SpeedSource::Tacho {
                        values: &tacho.values,
                        pulses_per_rev: 1.0,
                        level: None,
                    },
                    10.0,
                )?,
                electrical::power_analysis(&u, &i)?,
                fatigue::rainflow_analysis(&sig(app, "Dehnung DMS1")?, 32, Some(app.state.p.sn)),
            ]
            .into_iter()
            .map(|output| ResultItem {
                output: Arc::new(output),
                source: source.clone(),
            })
            .collect();
            let m = &mut app.state.meta;
            m.title = tr!("Prüfstandsmessung Lager 6205", "Test bench measurements for bearing 6205").into();
            m.subtitle = tr!(
                "Schwingung, Netzqualität und Betriebsfestigkeit",
                "Vibration, power quality, and fatigue strength"
            )
            .into();
            m.project = "Demo".into();
            m.test_object = tr!("Antrieb A1, Lager B-Seite", "Drive A1, bearing on side B").into();
            m.author = "Didi".into();
            app.state.tab = Tab::Report;
        }
        6 => {
            let mut ch = app.state.active_data().context("keine Datei")?.ds.channels[idx(app, "Strom L1")].clone();
            ch.name = "Stromstoß 100 kHz".into();
            ch.values = (0..8001)
                .map(|i| {
                    let distance = (i as f64 - 4000.0).abs();
                    (1.0 - distance / 12.0).max(0.0) * 250.0
                })
                .collect();
            ch.x = crate::data::XAxis::Uniform { x0: 0.0, dx: 0.00001 };
            ch.metadata = Default::default();
            app.state.p.pulse_limit_range = true;
            app.state.p.pulse_start = 0.0395;
            app.state.p.pulse_end = 0.0405;
            let result = crate::analysis::pulse::analysis(&ch, app.state.p.pulse_options())?;
            let revision = app.state.active_data().context("keine Datei")?.revision.clone();
            let name = app.state.append_channel(&revision, ch).context("Stromstoß fehlt")?;
            app.state.select_primary(idx(app, &name));
            app.state.checked.fill(false);
            show(app, Tab::Electrical, vec![result]);
        }
        7 => {
            app.state.select_primary(idx(app, "Spannung L1"));
            app.state.select_secondary(idx(app, "Strom L1"));
            let ds = &app.state.active_data().context("keine Datei")?.ds;
            let x = ds.find("Strom L1").context("Strom fehlt")?;
            let y = ds.find("Spannung L1").context("Spannung fehlt")?;
            let result = crate::analysis::characteristic::analysis(x, y, 40)?;
            show(app, Tab::Electrical, vec![result]);
        }
        _ => {}
    }
    Ok(())
}

/// Wird jeden Frame nach dem Zeichnen aufgerufen.
pub fn tick(app: &mut App, ctx: &egui::Context) {
    let Some(mut sc) = app.showcase.take() else { return };
    ctx.request_repaint();
    if let Some(done) = &sc.pending {
        if done.load(Ordering::SeqCst) {
            sc.pending = None;
            sc.step += 1;
            sc.frames = 0;
        }
    } else if sc.step >= SHOTS.len() {
        app.close_confirmed = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        return;
    } else if sc.frames == 0 {
        if let Err(e) = prepare(app, sc.step) {
            eprintln!("Screenshot {}: {e:#}", SHOTS[sc.step]);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        sc.frames = 1;
    } else if sc.frames < SETTLE_FRAMES {
        sc.frames += 1;
    } else {
        let done = Arc::new(AtomicBool::new(false));
        let flag = done.clone();
        let path = sc.dir.join(format!("{}.png", SHOTS[sc.step]));
        let c = ctx.clone();
        ctx.request_screenshot(move |img| {
            let [w, h] = img.resolution();
            let rgba: Vec<u8> = img.pixels().iter().flat_map(|p| p.to_array()).collect();
            match image::RgbaImage::from_raw(w as u32, h as u32, rgba).map(|b| b.save(&path)) {
                Some(Ok(())) => println!("gespeichert: {}", path.display()),
                Some(Err(e)) => eprintln!("{}: {e}", path.display()),
                None => eprintln!("{}: ungültige Bildgröße", path.display()),
            }
            flag.store(true, Ordering::SeqCst);
            c.request_repaint();
        });
        sc.pending = Some(done);
    }
    app.showcase = Some(sc);
}
