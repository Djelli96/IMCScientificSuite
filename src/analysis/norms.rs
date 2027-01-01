//! Normbewertungen.
//!
//! * ISO 10816 / ISO 20816: Effektivwert der **Schwinggeschwindigkeit** (mm/s) im Band
//!   10–1000 Hz. Die alte Version nahm den RMS des Rohsignals – bei Beschleunigungs-
//!   sensoren ist das physikalisch falsch. Hier wird Beschleunigung korrekt
//!   integriert; die Einheit des Kanals bestimmt die Umrechnung.
//! * ISO 2631-1: frequenzbewertete Beschleunigung mit den Bewertungsfiltern Wk/Wd/Wc
//!   (statt eines einfachen Bandpasses), dazu VDV, MTVV und Tages-Exposition A(8).
//! * DIN EN 60068-2-6/-64: Spitzen- und Effektivwert der Beschleunigung gegen Grenzwert.

use std::f64::consts::PI;

use anyhow::{Result, bail, ensure};
use num_complex::Complex64 as C;

use crate::dsp::{
    self,
    fft::{irfft, rfft, rfftfreq},
    integrate,
};
use crate::report::{AnalysisOutput, PlotSpec, Series, Table, Value, fmt_against, fmt_num};

use super::quantity::{G0, Quantity, classify};
use super::{Signal, time_series_plot};

/// Maschinenklassen mit Zonengrenzen A/B, B/C, C/D in mm/s (RMS).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MachineClass {
    Iso10816_1ClassI,
    Iso10816_1ClassII,
    Iso10816_1ClassIII,
    Iso10816_1ClassIV,
    Iso10816_3Group1Rigid,
    Iso10816_3Group1Flexible,
    Iso10816_3Group2Rigid,
    Iso10816_3Group2Flexible,
}

impl MachineClass {
    pub const ALL: [MachineClass; 8] = [
        MachineClass::Iso10816_1ClassI,
        MachineClass::Iso10816_1ClassII,
        MachineClass::Iso10816_1ClassIII,
        MachineClass::Iso10816_1ClassIV,
        MachineClass::Iso10816_3Group1Rigid,
        MachineClass::Iso10816_3Group1Flexible,
        MachineClass::Iso10816_3Group2Rigid,
        MachineClass::Iso10816_3Group2Flexible,
    ];

    pub fn name(self) -> &'static str {
        match self {
            MachineClass::Iso10816_1ClassI => tr!(
                "ISO 10816-1 Klasse I (kleine Maschinen ≤ 15 kW)",
                "ISO 10816-1 Class I (small machines ≤ 15 kW)"
            ),
            MachineClass::Iso10816_1ClassII => tr!(
                "ISO 10816-1 Klasse II (mittlere Maschinen 15–75 kW)",
                "ISO 10816-1 Class II (medium machines, 15–75 kW)"
            ),
            MachineClass::Iso10816_1ClassIII => tr!(
                "ISO 10816-1 Klasse III (große Maschinen, starr)",
                "ISO 10816-1 Class III (large machines, rigid support)"
            ),
            MachineClass::Iso10816_1ClassIV => tr!(
                "ISO 10816-1 Klasse IV (große Maschinen, elastisch)",
                "ISO 10816-1 Class IV (large machines, flexible support)"
            ),
            MachineClass::Iso10816_3Group1Rigid => tr!(
                "ISO 10816-3 Gruppe 1 (300 kW–50 MW), starr",
                "ISO 10816-3 Group 1 (300 kW–50 MW), rigid support"
            ),
            MachineClass::Iso10816_3Group1Flexible => tr!(
                "ISO 10816-3 Gruppe 1 (300 kW–50 MW), elastisch",
                "ISO 10816-3 Group 1 (300 kW–50 MW), flexible support"
            ),
            MachineClass::Iso10816_3Group2Rigid => tr!("ISO 10816-3 Gruppe 2 (15–300 kW), starr", "ISO 10816-3 Group 2 (15–300 kW), rigid support"),
            MachineClass::Iso10816_3Group2Flexible => tr!(
                "ISO 10816-3 Gruppe 2 (15–300 kW), elastisch",
                "ISO 10816-3 Group 2 (15–300 kW), flexible support"
            ),
        }
    }

    pub fn limits(self) -> [f64; 3] {
        match self {
            MachineClass::Iso10816_1ClassI => [0.71, 1.8, 4.5],
            MachineClass::Iso10816_1ClassII => [1.12, 2.8, 7.1],
            MachineClass::Iso10816_1ClassIII => [1.8, 4.5, 11.2],
            MachineClass::Iso10816_1ClassIV => [2.8, 7.1, 18.0],
            MachineClass::Iso10816_3Group1Rigid => [2.3, 4.5, 7.1],
            MachineClass::Iso10816_3Group1Flexible => [3.5, 7.1, 11.0],
            MachineClass::Iso10816_3Group2Rigid => [1.4, 2.8, 4.5],
            MachineClass::Iso10816_3Group2Flexible => [2.3, 4.5, 7.1],
        }
    }
}

fn zone(v: f64, l: [f64; 3]) -> (&'static str, &'static str) {
    if v < l[0] {
        ("A", tr!("Neu in Betrieb genommene Maschinen", "Newly commissioned machines"))
    } else if v < l[1] {
        (
            "B",
            tr!("Uneingeschränkter Langzeitbetrieb zulässig", "Unrestricted long-term operation is acceptable"),
        )
    } else if v < l[2] {
        (
            "C",
            tr!(
                "Kein Dauerbetrieb – Abhilfe bei Gelegenheit",
                "Unsuitable for continuous operation – correct when possible"
            ),
        )
    } else {
        ("D", tr!("Schwingungen können Schäden verursachen", "Vibration can cause damage"))
    }
}

/// Schwinggeschwindigkeit in mm/s im Band [f1, f2] aus Beschleunigung oder Geschwindigkeit.
pub fn velocity_mm_s(sig: &Signal, f1: f64, f2: f64) -> Result<Vec<f64>> {
    let (q, factor, _) = classify(&sig.unit);
    ensure!(
        sig.values.len() >= 4,
        tr!(
            "Die Schwinggeschwindigkeit benötigt mindestens vier Messwerte",
            "Vibration velocity requires at least four samples"
        )
    );
    ensure!(
        sig.fs.is_finite() && sig.fs > 0.0 && f1.is_finite() && f2.is_finite(),
        tr!("Ungültige Abtastrate oder Bandgrenze", "Invalid sample rate or band limit")
    );
    let f2 = f2.min(sig.fs / 2.0 * 0.95);
    ensure!(
        f1 >= 0.0 && f1 < f2,
        tr!(
            "Das Frequenzband für die Schwinggeschwindigkeit ist nach der Nyquist-Begrenzung leer oder umgekehrt",
            "The vibration velocity frequency band is empty or reversed after applying the Nyquist limit"
        )
    );
    match q {
        Quantity::Acceleration => {
            let a_si: Vec<f64> = sig.values.iter().map(|v| v * factor).collect();
            Ok(integrate::integrate_frequency_domain(&a_si, sig.fs, f1, f2)
                .iter()
                .map(|v| v * 1000.0)
                .collect())
        }
        Quantity::Velocity => {
            let v_si: Vec<f64> = sig.values.iter().map(|v| v * factor * 1000.0).collect();
            Ok(band_limit(&v_si, sig.fs, f1, f2))
        }
        _ => bail!(tr_fmt!(
            "ISO 10816/20816 braucht Beschleunigung (g, m/s²) oder Geschwindigkeit (mm/s, m/s). \
             Kanal '{}' hat die Einheit '{}'. Bitte Einheit prüfen.",
            "ISO 10816/20816 requires acceleration (g, m/s²) or velocity (mm/s, m/s). Channel '{}' has unit '{}'; check the unit.",
            sig.name,
            sig.unit
        )),
    }
}

/// Idealer Bandpass im Frequenzbereich (für RMS-Kennwerte).
pub fn band_limit(x: &[f64], fs: f64, f1: f64, f2: f64) -> Vec<f64> {
    let n = x.len();
    let spec = rfft(&dsp::detrend_constant(x));
    let freq = rfftfreq(n, fs);
    let out: Vec<C> = spec
        .iter()
        .zip(&freq)
        .map(|(v, f)| if *f >= f1 && *f <= f2 { *v } else { C::new(0.0, 0.0) })
        .collect();
    irfft(&out, n)
}

pub fn iso_10816(sig: &Signal, class: MachineClass, f_low: f64) -> Result<AnalysisOutput> {
    let v = velocity_mm_s(sig, f_low, 1000.0)?;
    let steady = integrate::steady_slice(&v);
    let rms = dsp::rms(steady);
    let peak = dsp::max_abs(steady);
    let l = class.limits();
    let (z, meaning) = zone(rms, l);
    let mut out = AnalysisOutput::new(
        tr!("Normbewertung", "Assessment against standards"),
        tr!(
            "Schwingstärke nach ISO 10816 / ISO 20816",
            "Vibration severity according to ISO 10816 / ISO 20816"
        ),
        sig.label(),
    );
    out.tables.push(Table::key_values(
        tr!("Bewertung", "Assessment"),
        vec![
            (tr!("Maschinenklasse", "Machine class"), Value::Text(class.name().into()), ""),
            (
                tr!("Frequenzband", "Frequency band"),
                Value::Text(format!("{}–{} Hz", fmt_num(f_low), fmt_num(1000f64.min(sig.fs / 2.0 * 0.95)))),
                "",
            ),
            (tr!("Schwinggeschwindigkeit v_RMS", "Vibration velocity v_RMS"), rms.into(), "mm/s"),
            (tr!("Schwinggeschwindigkeit v_Spitze", "Peak vibration velocity v_peak"), peak.into(), "mm/s"),
            (
                tr!("Zonengrenzen A/B – B/C – C/D", "Zone boundaries A/B – B/C – C/D"),
                Value::Text(format!("{} – {} – {}", fmt_num(l[0]), fmt_num(l[1]), fmt_num(l[2]))),
                "mm/s",
            ),
            ("Zone", z.into(), ""),
            (tr!("Bedeutung", "Meaning"), meaning.into(), ""),
        ],
    ));
    // Knapp neben einer Zonengrenze muss der Wert von ihr unterscheidbar bleiben.
    let nearest = l.into_iter().min_by(|a, b| (a - rms).abs().total_cmp(&(b - rms).abs())).unwrap_or(f64::NAN);
    out.summary.push(format!("v_RMS = {} mm/s → Zone {z}: {meaning}.", fmt_against(rms, nearest).0));
    let upper = 0.95 * sig.fs / 2.0;
    if upper < 1000.0 {
        out.summary.push(tr_fmt!(
            "Achtung: Die Abtastrate {} Hz begrenzt das Band auf {} Hz statt 1000 Hz. Anteile darüber fehlen – v_RMS und Zone können zu günstig ausfallen.",
            "Warning: The sampling rate of {} Hz limits the band to {} Hz instead of 1000 Hz. Components above are missing, so v_RMS and the zone may be too favorable.",
            fmt_num(sig.fs),
            fmt_num(upper)
        ));
    }
    if classify(&sig.unit).0 == Quantity::Acceleration {
        out.summary.push(tr_fmt!(
            "Geschwindigkeit durch Integration der Beschleunigung ({}) im Frequenzbereich berechnet.",
            "Velocity calculated by integrating the acceleration ({}) in the frequency domain.",
            sig.unit
        ));
    }
    let vs = Signal {
        name: format!("{} (v)", sig.name),
        unit: "mm/s".into(),
        values: v,
        ..sig.clone()
    };
    out.plots.push(
        PlotSpec::xy(
            tr_fmt!("Schwinggeschwindigkeit – {}", "Vibration velocity – {}", sig.name),
            tr!("Zeit [s]", "Time [s]"),
            "v [mm/s]",
            vec![time_series_plot(&vs, 4000)],
        )
        .with_hlines(vec![(l[1], "B/C".into()), (-l[1], String::new()), (l[2], "C/D".into()), (-l[2], String::new())]),
    );
    Ok(out)
}

/// Bewertungsfilter nach ISO 2631-1 / ISO 8041.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weighting {
    /// vertikal (z), sitzend/stehend – Gesundheit, Komfort
    Wk,
    /// horizontal (x, y)
    Wd,
    /// Rückenlehne x
    Wc,
}

impl Weighting {
    pub const ALL: [Weighting; 3] = [Weighting::Wk, Weighting::Wd, Weighting::Wc];
    pub fn name(self) -> &'static str {
        match self {
            Weighting::Wk => tr!("Wk (vertikal, z)", "Wk (vertical, z)"),
            Weighting::Wd => "Wd (horizontal, x/y)",
            Weighting::Wc => tr!("Wc (Rückenlehne)", "Wc (seat back)"),
        }
    }

    /// Frequenzgang H(j2πf)
    pub fn response(self, f: f64) -> C {
        let s = C::new(0.0, 2.0 * PI * f);
        let w = |f: f64| 2.0 * PI * f;
        let q1 = 1.0 / 2f64.sqrt();
        let (f1, f2) = (0.4, 100.0);
        let (f3, f4, q4, step) = match self {
            Weighting::Wk => (12.5, 12.5, 0.63, Some((2.37, 0.91, 3.35, 0.91))),
            Weighting::Wd => (2.0, 2.0, 0.63, None),
            Weighting::Wc => (8.0, 8.0, 0.63, None),
        };
        let (w1, w2, w3, w4) = (w(f1), w(f2), w(f3), w(f4));
        let hh = s * s / (s * s + s * w1 / q1 + w1 * w1);
        let hl = w2 * w2 / (s * s + s * w2 / q1 + w2 * w2);
        let ht = (1.0 + s / w3) / (1.0 + s / (q4 * w4) + s * s / (w4 * w4));
        let hs = match step {
            Some((f5, q5, f6, q6)) => {
                let (w5, w6) = (w(f5), w(f6));
                (1.0 + s / (q5 * w5) + s * s / (w5 * w5)) / (1.0 + s / (q6 * w6) + s * s / (w6 * w6)) * (w5 / w6).powi(2)
            }
            None => C::new(1.0, 0.0),
        };
        hh * hl * ht * hs
    }
}

pub fn iso_2631(sig: &Signal, weighting: Weighting, exposure_hours: f64) -> Result<AnalysisOutput> {
    let (q, factor, _) = classify(&sig.unit);
    if q != Quantity::Acceleration {
        bail!(tr_fmt!(
            "ISO 2631 braucht eine Beschleunigung (g oder m/s²); Kanal '{}' hat '{}'",
            "ISO 2631 requires acceleration (g or m/s²); channel '{}' has '{}'",
            sig.name,
            sig.unit
        ));
    }
    let a: Vec<f64> = sig.values.iter().map(|v| v * factor).collect();
    let n = a.len();
    ensure!(
        n > 0 && sig.fs.is_finite() && sig.fs > 0.0,
        tr!(
            "ISO 2631 benötigt Messwerte mit gültiger Abtastrate",
            "ISO 2631 requires samples with a valid sample rate"
        )
    );
    let padded_len = n
        .checked_mul(2)
        .and_then(usize::checked_next_power_of_two)
        .ok_or_else(|| anyhow::anyhow!(tr!("Signal ist zu lang für die Bewertungsfilterung", "Signal is too long for weighting")))?;
    let mut padded = dsp::detrend_constant(&a);
    // Pad the recorded, mean-corrected section so the FFT filter does not
    // immediately wrap the end of the record back to its beginning.
    padded.resize(padded_len, 0.0);
    let spec = rfft(&padded);
    let freq = rfftfreq(padded_len, sig.fs);
    let weighted: Vec<C> = spec.iter().zip(&freq).map(|(v, f)| v * weighting.response(*f)).collect();
    let mut aw = irfft(&weighted, padded_len);
    aw.truncate(n);
    let rms = dsp::rms(&aw);
    let dt = 1.0 / sig.fs;
    let vdv = (aw.iter().map(|v| v.powi(4)).sum::<f64>() * dt).powf(0.25);
    // MTVV: maximaler gleitender Effektivwert über 1 s
    let win = (sig.fs as usize).max(1).min(n);
    let mut acc: f64 = aw[..win].iter().map(|v| v * v).sum();
    let mut mtvv = acc;
    for i in win..n {
        acc += aw[i] * aw[i] - aw[i - win] * aw[i - win];
        mtvv = mtvv.max(acc);
    }
    let mtvv = (mtvv / win as f64).max(0.0).sqrt();
    let crest = dsp::max_abs(&aw) / rms;
    // Richtlinie 2002/44/EG, Anhang B: horizontale Achsen x/y mit
    // Faktor 1,4, vertikale Achse z mit Faktor 1,0.
    let exposure_factor = match weighting {
        Weighting::Wd => Some(1.4),
        Weighting::Wk => Some(1.0),
        Weighting::Wc => None,
    };
    let comfort = if rms < 0.315 {
        tr!("nicht unangenehm", "not uncomfortable")
    } else if rms < 0.63 {
        tr!("etwas unangenehm", "a little uncomfortable")
    } else if rms < 1.0 {
        tr!("ziemlich unangenehm", "fairly uncomfortable")
    } else if rms < 1.6 {
        tr!("unangenehm", "uncomfortable")
    } else if rms < 2.5 {
        tr!("sehr unangenehm", "very uncomfortable")
    } else {
        tr!("extrem unangenehm", "extremely uncomfortable")
    };
    let mut out = AnalysisOutput::new(
        tr!("Normbewertung", "Assessment against standards"),
        tr!("Ganzkörperschwingungen nach ISO 2631-1", "Whole-body vibration according to ISO 2631-1"),
        sig.label(),
    );
    if sig.fs < 160.0 {
        out.summary.push(
            tr!(
                "Abtastrate unter 160 Hz: a_w, VDV und MTVV können unterschätzt werden.",
                "Sampling rate below 160 Hz: a_w, VDV and MTVV may be underestimated."
            )
            .into(),
        );
    }
    let mut metrics = vec![
        (tr!("Bewertungsfilter", "Weighting filter"), Value::Text(weighting.name().into()), ""),
        (
            tr!("Frequenzbewertete Beschleunigung a_w", "Frequency-weighted acceleration a_w"),
            rms.into(),
            "m/s²",
        ),
        (tr!("Scheitelfaktor", "Crest factor"), crest.into(), ""),
        ("Vibration Dose Value VDV", vdv.into(), tr!("m/s^1,75", "m/s^1.75")),
        ("MTVV (1 s)", mtvv.into(), "m/s²"),
        (tr!("Komfort (Anhang C)", "Comfort (Annex C)"), comfort.into(), ""),
    ];
    if crest > 9.0 {
        out.summary.push(tr_fmt!(
            "Scheitelfaktor {} > 9: Nach ISO 2631-1 ist zusätzlich der VDV maßgeblich.",
            "Crest factor {} > 9: ISO 2631-1 also calls for considering the VDV.",
            fmt_num(crest)
        ));
    }
    if let Some(k) = exposure_factor {
        let a8 = k * rms * (exposure_hours / 8.0).sqrt();
        metrics.extend([
            (tr!("Achsfaktor k für A(8)", "Axis factor k for A(8)"), k.into(), ""),
            (tr!("Expositionsdauer je Tag", "Daily exposure duration"), exposure_hours.into(), "h"),
            (tr!("Tages-Exposition A(8)", "Daily exposure A(8)"), a8.into(), "m/s²"),
            (
                tr!("Auslösewert / Grenzwert (2002/44/EG)", "Action value / limit value (2002/44/EC)"),
                Value::Text(tr!("0,5 / 1,15", "0.5 / 1.15").into()),
                "m/s²",
            ),
        ]);
        let assessment = if a8 >= 1.15 {
            tr!("Expositionsgrenzwert erreicht oder überschritten!", "Exposure limit reached or exceeded!")
        } else if a8 >= 0.5 {
            tr!("Auslösewert erreicht oder überschritten.", "Exposure action value reached or exceeded.")
        } else {
            tr!("unter dem Auslösewert.", "below the exposure action value.")
        };
        out.summary.push(tr_fmt!(
            "a_w = {} m/s² ({comfort}); A(8) dieser Achse = {} m/s² – {assessment}",
            "a_w = {} m/s² ({comfort}); A(8) for this axis = {} m/s² – {assessment}",
            fmt_num(rms),
            fmt_num(a8)
        ));
    } else {
        out.summary.push(tr_fmt!(
            "a_w = {} m/s² ({comfort}); nur Komfortbewertung.",
            "a_w = {} m/s² ({comfort}); comfort rating only.",
            fmt_num(rms)
        ));
    }
    out.tables.push(Table::key_values(tr!("Kennwerte", "Metrics"), metrics));
    let fplot: Vec<f64> = (0..200).map(|i| 0.1 * 10f64.powf(i as f64 * 3.5 / 199.0)).collect();
    let mag: Vec<f64> = fplot.iter().map(|f| weighting.response(*f).norm()).collect();
    out.plots.push(
        PlotSpec::xy(
            tr_fmt!("Bewertungsfilter {}", "Weighting filter {}", weighting.name()),
            tr!("Frequenz [Hz]", "Frequency [Hz]"),
            "|H|",
            vec![Series::line("|H(f)|", fplot, mag)],
        )
        .log_x(),
    );
    let ws = Signal {
        name: format!("{} (a_w)", sig.name),
        unit: "m/s²".into(),
        values: aw,
        ..sig.clone()
    };
    out.plots.push(PlotSpec::xy(
        tr_fmt!("Bewertete Beschleunigung – {}", "Weighted acceleration – {}", sig.name),
        tr!("Zeit [s]", "Time [s]"),
        "a_w [m/s²]",
        vec![time_series_plot(&ws, 4000)],
    ));
    Ok(out)
}

pub fn din_en_60068(sig: &Signal, limit_g: Option<f64>) -> AnalysisOutput {
    let (q, factor, _) = classify(&sig.unit);
    let is_acceleration = q == Quantity::Acceleration;
    let (to_g, unit) = if is_acceleration { (factor / G0, "g") } else { (1.0, sig.unit.as_str()) };
    let peak = dsp::max_abs(&sig.values) * to_g;
    let rms = dsp::rms(&dsp::detrend_constant(&sig.values)) * to_g;
    let mut out = AnalysisOutput::new(
        tr!("Normbewertung", "Assessment against standards"),
        tr!("Prüfung nach DIN EN 60068-2-6 / -64", "Test according to DIN EN 60068-2-6 / -64"),
        sig.label(),
    );
    let mut rows = if is_acceleration {
        vec![
            (tr!("Spitzenbeschleunigung", "Peak acceleration"), Value::Num(peak), unit),
            (tr!("Effektivwert (g_RMS)", "RMS (g_RMS)"), Value::Num(rms), unit),
        ]
    } else {
        vec![
            (tr!("Spitzenwert", "Peak value"), Value::Num(peak), unit),
            (tr!("Effektivwert (ohne Gleichanteil)", "RMS (excluding DC)"), Value::Num(rms), unit),
        ]
    };
    if let Some(l) = limit_g.filter(|_| is_acceleration) {
        rows.push((tr!("Grenzwert (Spitze)", "Limit (peak)"), Value::Num(l), "g"));
        rows.push((tr!("Bestanden", "Passed"), Value::Bool(peak <= l), ""));
        let (peak_text, limit_text) = fmt_against(peak, l);
        out.summary.push(if peak <= l {
            tr_fmt!("Bestanden: Spitze {} g ≤ {} g.", "Pass: peak {} g ≤ {} g.", peak_text, limit_text)
        } else {
            tr_fmt!("NICHT bestanden: Spitze {} g > {} g.", "Fail: peak {} g > {} g.", peak_text, limit_text)
        });
    }
    if !is_acceleration {
        out.summary.push(tr_fmt!(
            "Keine Bewertung: Einheit '{}' ist keine Beschleunigung (g, m/s²). Der Grenzwert in g ist nicht anwendbar.",
            "Not assessed: Unit '{}' is not an acceleration unit (g, m/s²). The limit in g does not apply.",
            sig.unit
        ));
    }
    out.tables.push(Table::key_values(tr!("Kennwerte", "Metrics"), rows));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizontal_a8_includes_axis_factor_and_seat_back_is_comfort_only() {
        let fs = 256.0;
        let frequency = 1.0;
        let amplitude = 2.0_f64.sqrt() / Weighting::Wd.response(frequency).norm();
        let mut sig = Signal {
            name: "Acceleration".into(),
            unit: "m/s²".into(),
            values: (0..256).map(|i| amplitude * (2.0 * PI * frequency * i as f64 / fs).sin()).collect(),
            fs,
            t0: 0.0,
            processing: None,
        };
        let initial = iso_2631(&sig, Weighting::Wd, 8.0).unwrap();
        let Value::Num(rms) = initial.tables[0].rows[1][1] else {
            panic!("expected numeric RMS")
        };
        sig.values.iter_mut().for_each(|value| *value /= rms);
        let horizontal = iso_2631(&sig, Weighting::Wd, 8.0).unwrap();
        let row = horizontal.tables[0]
            .rows
            .iter()
            .find(|row| row[0].display().contains("A(8)") && row[2].display() == "m/s²")
            .unwrap();
        let Value::Num(exposure) = row[1] else { panic!("expected numeric A(8)") };
        assert!((exposure - 1.4).abs() < 1e-12, "A(8) = {exposure}");
        let comfort = iso_2631(&sig, Weighting::Wc, 8.0).unwrap();
        assert!(
            comfort
                .summary
                .iter()
                .any(|message| message.contains("nur Komfortbewertung") || message.contains("comfort rating only"))
        );
        assert!(
            comfort.tables[0]
                .rows
                .iter()
                .all(|row| !row[0].display().contains("A(8)") && !row[0].display().contains("2002/44"))
        );
    }

    #[test]
    fn iso2631_zero_pads_weighting_and_warns_below_160_hz() {
        let sig = Signal {
            name: "Shaker".into(),
            unit: "m/s²".into(),
            values: (0..37).map(|i| (i as f64 * 0.17).cos()).collect(),
            fs: 150.0,
            t0: 0.0,
            processing: None,
        };
        let report = iso_2631(&sig, Weighting::Wk, 8.0).unwrap();
        assert!(report.summary.iter().any(|message| message.contains("160 Hz") && message.contains("MTVV")));
        let mut padded = dsp::detrend_constant(&sig.values);
        padded.resize(128, 0.0); // next power of two greater than 2 × 37
        let weighted: Vec<_> = rfft(&padded)
            .into_iter()
            .zip(rfftfreq(128, sig.fs))
            .map(|(value, frequency)| value * Weighting::Wk.response(frequency))
            .collect();
        let expected = irfft(&weighted, 128);
        let PlotSpec::Xy { series, .. } = &report.plots[1] else {
            panic!("expected weighted acceleration plot")
        };
        assert_eq!(series[0].y, expected[..37]);
    }

    #[test]
    fn wk_reference_values() {
        // ISO 2631-1 Tabelle 3: Wk bei 1 Hz ≈ 0,482; bei 8 Hz ≈ 1,024; Wd bei 1 Hz ≈ 1,011
        assert!(
            (Weighting::Wk.response(1.0).norm() - 0.482).abs() < 0.02,
            "{}",
            Weighting::Wk.response(1.0).norm()
        );
        assert!(
            (Weighting::Wk.response(8.0).norm() - 1.024).abs() < 0.03,
            "{}",
            Weighting::Wk.response(8.0).norm()
        );
        assert!(
            (Weighting::Wd.response(1.0).norm() - 1.011).abs() < 0.03,
            "{}",
            Weighting::Wd.response(1.0).norm()
        );
    }

    #[test]
    fn velocity_from_acceleration_in_g() {
        // a = 1 g Spitze bei 100 Hz → v_peak = 9.80665/(2π·100) m/s = 15.6 mm/s, RMS 11.04 mm/s
        let fs = 10_000.0;
        let a: Vec<f64> = (0..20_000).map(|i| (2.0 * PI * 100.0 * i as f64 / fs).sin()).collect();
        let sig = Signal {
            name: "a".into(),
            unit: "g".into(),
            values: a,
            fs,
            t0: 0.0,
            processing: None,
        };
        let v = velocity_mm_s(&sig, 10.0, 1000.0).unwrap();
        let rms = dsp::rms(&v[2000..18000]);
        assert!((rms - 11.036).abs() < 0.1, "rms = {rms}");
    }
    #[test]
    fn velocity_rejects_empty_reversed_and_too_short_bands() {
        let mut signal = Signal {
            name: "Shaker".into(),
            unit: "m/s²".into(),
            values: vec![0.0; 8],
            fs: 100.0,
            t0: 0.0,
            processing: None,
        };
        assert!(velocity_mm_s(&signal, 20.0, 10.0).is_err());
        assert!(velocity_mm_s(&signal, 50.0, 100.0).is_err());
        signal.values.truncate(3);
        assert!(velocity_mm_s(&signal, 1.0, 10.0).is_err());
    }
}
