//! Register „Schwingung“: Bewertung nach ISO 10816/20816, Integration a → v → s,
//! Diagnosekennwerte, Hüllkurvenanalyse mit Lagerfrequenzen, Ordnungsanalyse,
//! Ganzkörperschwingung nach ISO 2631-1 und Schock/Vibration nach DIN EN 60068.

use eframe::egui;

use super::{channel_hint, channel_pair, combo, num, run_tip, section};
use crate::analysis::quantity::Quantity;
use crate::analysis::vibration::{self, BearingGeometry, SpeedSource};
use crate::analysis::{norms, vibration::integration_analysis};
use crate::data::{Channel, XAxis};
use crate::gui::app::App;
use crate::gui::source::{Parameter, parameter};
use crate::report::fmt_num;

const MOTION: [Quantity; 3] = [Quantity::Acceleration, Quantity::Velocity, Quantity::Displacement];

pub fn params(ui: &mut egui::Ui, app: &mut App) {
    channel_hint(ui, app, &MOTION, tr!("Schwingungsanalysen", "vibration analysis"));
    ui.horizontal_wrapped(|ui| {
        section(ui, "ISO 10816 / 20816");
        combo(
            ui,
            "machine",
            tr!("Maschinenklasse", "Machine class"),
            &mut app.state.p.machine_class,
            &norms::MachineClass::ALL,
            norms::MachineClass::name,
        );
        num(ui, tr!("ab", "from"), &mut app.state.p.f_low, 0.1..=1000.0, 0.5, "Hz");
        if run_tip(
            ui,
            tr!("Zustand bewerten", "Assess condition"),
            tr!(
                "Effektivwert der Schwinggeschwindigkeit (10/2 Hz … 1 kHz) mit Zonen A–D.\nBeschleunigung (g, m/s²) wird automatisch integriert.",
                "RMS vibration velocity (10/2 Hz … 1 kHz) with zones A–D.\nAcceleration (g, m/s²) is integrated automatically."
            ),
        ) {
            let (c, f) = (app.state.p.machine_class, app.state.p.f_low);
            app.analyze_primary("ISO 10816", vec![], move |s| Ok(vec![norms::iso_10816(&s, c, f)?]));
        }
        if run_tip(
            ui,
            tr!("Diagnose", "Diagnostics"),
            tr!(
                "Kurtosis, Crest-Faktor, K(t)-Kennwert und die stärksten Spektrallinien",
                "Kurtosis, crest factor, K(t) metric and the strongest spectral lines"
            ),
        ) {
            app.analyze_primary(tr!("Schwingungsdiagnose", "Vibration diagnostics"), vec![], |s| {
                Ok(vec![vibration::diagnostics(&s)])
            });
        }
    });
    ui.horizontal_wrapped(|ui| {
        section(ui, "Integration");
        num(ui, "Band", &mut app.state.p.f_low, 0.1..=1000.0, 0.5, "");
        num(ui, "…", &mut app.state.p.f_high, 1.0..=1e6, 10.0, "Hz");
        if run_tip(
            ui,
            "a → v → s",
            tr!(
                "Beschleunigung, Geschwindigkeit und Weg im Band (Integration im Frequenzbereich, ohne Drift)",
                "Acceleration, velocity and displacement in the selected band (drift-free integration in the frequency domain)"
            ),
        ) {
            let (f1, f2) = (app.state.p.f_low, app.state.p.f_high);
            app.analyze_primary("Integration", vec![band(f1, f2)], move |s| Ok(vec![integration_analysis(&s, f1, f2)?]));
        }
        if run_tip(
            ui,
            tr!("v als Kanal", "Save velocity as channel"),
            tr!(
                "Schwinggeschwindigkeit in mm/s als neuen Kanal anlegen",
                "Create a new channel for vibration velocity in mm/s"
            ),
        ) {
            velocity_channel(app);
        }
    });
    ui.horizontal_wrapped(|ui| {
        section(ui, tr!("Hüllkurve / Wälzlager", "Envelope / rolling bearings"));
        num(ui, "Band", &mut app.state.p.env_f1, 1.0..=1e6, 50.0, "");
        num(ui, "…", &mut app.state.p.env_f2, 1.0..=1e6, 50.0, "Hz");
        num(ui, tr!("Wellendrehzahl", "Shaft speed"), &mut app.state.p.shaft_rpm, 0.0..=1e6, 5.0, "1/min");
        ui.checkbox(&mut app.state.p.use_bearing, tr!("Lagergeometrie", "Bearing geometry"));
        if app.state.p.use_bearing {
            let p = &mut app.state.p;
            num(ui, tr!("Wälzkörper", "Rolling elements"), &mut p.bearing_z, 3.0..=100.0, 1.0, "");
            num(ui, tr!("Ø Wälzkörper", "Rolling element diameter"), &mut p.bearing_d, 0.01..=1000.0, 0.01, "mm");
            num(ui, tr!("Ø Teilkreis", "Pitch diameter"), &mut p.bearing_dp, 0.01..=5000.0, 0.01, "mm");
            num(ui, tr!("Druckwinkel", "Contact angle"), &mut p.bearing_alpha, 0.0..=60.0, 0.5, "°");
        }
        if run_tip(
            ui,
            tr!("Hüllkurvenspektrum", "Envelope spectrum"),
            tr!(
                "Bandpass im Resonanzbereich → Hüllkurve → Spektrum.\nMit Lagergeometrie werden BPFO, BPFI, BSF und FTF markiert und bewertet.",
                "Band-pass filter around the resonance, then calculate the envelope and its spectrum.\nBearing geometry lets you identify and assess BPFO, BPFI, BSF and FTF.",
            ),
        ) {
            let p = &app.state.p;
            let band = (p.env_f1, p.env_f2);
            let shaft = (p.shaft_rpm > 0.0).then_some(p.shaft_rpm / 60.0);
            let bearing = p.use_bearing.then_some(BearingGeometry {
                rolling_elements: p.bearing_z,
                ball_diameter: p.bearing_d,
                pitch_diameter: p.bearing_dp,
                contact_angle_deg: p.bearing_alpha,
            });
            if bearing.is_some() && shaft.is_none() {
                super::log_err(app, anyhow::anyhow!(tr!("Für Lagerfrequenzen bitte die Wellendrehzahl angeben", "Enter the shaft speed to calculate bearing frequencies")));
            } else {
                let mut settings = vec![parameter(tr!("Wellendrehzahl", "Shaft speed"), shaft.map_or(0.0, |hz| hz * 60.0), "1/min")];
                if let Some(bearing) = bearing {
                    settings.extend([
                        parameter(tr!("Wälzkörper", "Rolling elements"), bearing.rolling_elements, ""),
                        parameter(tr!("Ø Wälzkörper", "Rolling element diameter"), bearing.ball_diameter, "mm"),
                        parameter(tr!("Ø Teilkreis", "Pitch diameter"), bearing.pitch_diameter, "mm"),
                        parameter(tr!("Druckwinkel", "Contact angle"), bearing.contact_angle_deg, "°"),
                    ]);
                }
                app.analyze_primary(tr!("Hüllkurve", "Envelope"), settings, move |s| Ok(vec![vibration::envelope_spectrum(&s, band, shaft, bearing)?]));
            }
        }
    });
    ui.horizontal_wrapped(|ui| {
        section(ui, tr!("Ordnungsanalyse", "Order analysis"));
        num(ui, tr!("bis Ordnung", "Maximum order"), &mut app.state.p.order_max, 1.0..=200.0, 0.5, "");
        ui.checkbox(&mut app.state.p.order_use_tacho, tr!("Drehzahl aus Tacho (Zweitkanal)", "Speed from tachometer (secondary channel)"));
        if app.state.p.order_use_tacho {
            num(ui, tr!("Impulse/U", "Pulses/rev"), &mut app.state.p.pulses_per_rev, 0.01..=10_000.0, 1.0, "");
        } else {
            ui.weak(tr_fmt!("konstant {} 1/min", "constant {} rpm", fmt_num(app.state.p.shaft_rpm)));
        }
        if run_tip(
            ui,
            tr!("Ordnungsspektrum", "Order spectrum"),
            tr!(
                "Amplituden über Vielfachen der Drehfrequenz.\nMit Tacho: Winkelabtastung mit Anti-Aliasing und bei ausreichender Drehzahlvariation eine Ordnungskarte.",
                "Amplitude versus multiples of the rotational frequency.\nWith a tachometer: angle resampling with anti-aliasing and an order map when speed varies sufficiently.",
            ),
        ) {
            run_order_analysis(app);
        }
    });
    ui.horizontal_wrapped(|ui| {
        section(ui, "ISO 2631-1");
        combo(
            ui,
            "weighting",
            tr!("Bewertung", "Weighting"),
            &mut app.state.p.weighting,
            &norms::Weighting::ALL,
            norms::Weighting::name,
        );
        num(
            ui,
            tr!("Exposition", "Exposure"),
            &mut app.state.p.exposure_h,
            0.01..=24.0,
            0.25,
            tr!("h/Tag", "h/day"),
        );
        if run_tip(
            ui,
            tr!("Ganzkörperschwingung", "Whole-body vibration"),
            tr!(
                "Frequenzbewertete Beschleunigung a_w, VDV, MTVV, Tagesexposition A(8) und Komfortstufe",
                "Frequency-weighted acceleration a_w, VDV, MTVV, daily exposure A(8) and comfort level"
            ),
        ) {
            let (w, h) = (app.state.p.weighting, app.state.p.exposure_h);
            let settings = vec![
                parameter(tr!("Bewertung", "Weighting"), w.name(), ""),
                parameter(tr!("Exposition", "Exposure"), h, tr!("h/Tag", "h/day")),
            ];
            app.analyze_primary("ISO 2631-1", settings, move |s| Ok(vec![norms::iso_2631(&s, w, h)?]));
        }
        ui.separator();
        section(ui, "DIN EN 60068");
        num(ui, tr!("Grenzwert", "Limit"), &mut app.state.p.din_limit_g, 0.0..=10_000.0, 0.5, "g");
        if run_tip(
            ui,
            tr!("Schock/Vibration prüfen", "Check shock and vibration"),
            tr!(
                "Spitzenwerte, Effektivwert und Überschreitungen gegenüber dem Prüfgrenzwert",
                "Peak and RMS values, plus instances where the test limit was exceeded"
            ),
        ) {
            let l = app.state.p.din_limit_g;
            let settings = vec![parameter(tr!("Grenzwert", "Limit"), l, "g")];
            app.analyze_primary("DIN EN 60068", settings, move |s| Ok(vec![norms::din_en_60068(&s, (l > 0.0).then_some(l))]));
        }
    });
}

fn band(from: f64, to: f64) -> Parameter {
    parameter("Band", format!("{}–{}", fmt_num(from), fmt_num(to)), "Hz")
}

fn velocity_channel(app: &mut App) {
    let Some(data) = app.state.active_data() else { return };
    let index = app.state.primary;
    let Some(name) = data.ds.channels.get(index).map(|channel| channel.name.clone()) else {
        return;
    };
    let file_trigger = data.ds.trigger_time.clone();
    let (f1, f2) = (app.state.p.f_low, app.state.p.f_high);
    app.derive_channel(
        tr_fmt!("Geschwindigkeit aus {name}", "Velocity from {name}"),
        vec![band(f1, f2)],
        move |input| {
            let source = input.recorded(index)?;
            let s = input.signal(index)?;
            let mut metadata = source.metadata.for_derived_channel(true);
            metadata.trigger_time = metadata.trigger_time.or(file_trigger);
            metadata.derivation = Some(crate::data::Derivation::new(
                vec![source.name.clone()],
                crate::data::DerivationOperation::Velocity {
                    lower_hz: f1,
                    upper_hz: f2,
                    sample_rate_hz: s.fs,
                },
            ));
            // Signal preparation can trim missing endpoints or replace an overridden
            // sample grid. Original segment indexes then no longer address this output.
            let same_grid = matches!(source.x, XAxis::Uniform { dx, x0 } if dx == 1.0 / s.fs && x0 == s.t0 && source.len() == s.values.len());
            if !same_grid {
                metadata.segments.clear();
            }
            let mut v = norms::velocity_mm_s(&s, f1, f2)?;
            restore_velocity_gaps(&source.values, &mut v);
            let channel = Channel {
                name: format!("{} v", s.name),
                unit: "mm/s".into(),
                comment: tr_fmt!(
                    "berechnet: Schwinggeschwindigkeit aus „{}“, Band {}–{} Hz",
                    "calculated: vibration velocity from “{}”, band {}–{} Hz",
                    s.name,
                    fmt_num(f1),
                    fmt_num(f2)
                ),
                values: v,
                x: XAxis::Uniform { dx: 1.0 / s.fs, x0: s.t0 },
                x_is_time: true,
                x_unit: "s".into(),
                source_x_unit: "s".into(),
                metadata,
            };
            Ok((channel, None))
        },
    );
}

fn restore_velocity_gaps(source: &[f64], velocity: &mut [f64]) {
    // Signal::from_channel trims leading/trailing nonfinite samples before
    // filtering, so the first output sample matches the first valid input.
    let first = source.iter().position(|sample| sample.is_finite()).unwrap_or(source.len());
    for (original, output) in source[first..].iter().zip(velocity) {
        if !original.is_finite() {
            *output = f64::NAN;
        }
    }
}

pub(in crate::gui) fn run_order_analysis(app: &mut App) {
    let max_order = app.state.p.order_max;
    let mut settings = vec![parameter(tr!("bis Ordnung", "Maximum order"), max_order, "")];
    if app.state.p.order_use_tacho {
        let ppr = app.state.p.pulses_per_rev;
        let Some((signal, tacho)) = channel_pair(app) else { return };
        settings.push(parameter(tr!("Impulse/U", "Pulses/rev"), ppr, ""));
        app.analyze(tr!("Ordnungsanalyse", "Order analysis"), &[signal, tacho], settings, move |input| {
            let (signal, tacho) = input.aligned_pair(signal, tacho)?;
            let speed = SpeedSource::Tacho {
                values: &tacho.values,
                pulses_per_rev: ppr,
                level: None,
            };
            Ok(vec![vibration::order_analysis(&signal, speed, max_order)?])
        });
    } else {
        let rpm = app.state.p.shaft_rpm;
        if rpm <= 0.0 {
            super::log_err(
                app,
                anyhow::anyhow!(tr!(
                    "Bitte eine Wellendrehzahl > 0 angeben oder den Tachokanal verwenden",
                    "Enter a shaft speed above zero or use the tachometer channel"
                )),
            );
            return;
        }
        settings.push(parameter(tr!("Wellendrehzahl", "Shaft speed"), rpm, "1/min"));
        app.analyze_primary(tr!("Ordnungsanalyse", "Order analysis"), settings, move |s| {
            Ok(vec![vibration::order_analysis(&s, SpeedSource::Constant(rpm), max_order)?])
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derived_velocity_retains_original_gaps_after_signal_trimming() {
        let measurements = [f64::NAN, 1.0, f64::NAN, 4.0, f64::INFINITY, 2.0, f64::NAN];
        let mut velocity = [3.0; 5];
        restore_velocity_gaps(&measurements, &mut velocity);
        assert_eq!([velocity[0], velocity[2], velocity[4]], [3.0; 3]);
        assert!(velocity[1].is_nan() && velocity[3].is_nan());
    }
}
