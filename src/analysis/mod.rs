//! Fachliche Auswertungen. Jede Funktion liefert ein
//! [`AnalysisOutput`](crate::report::AnalysisOutput) mit Tabellen und Diagrammen.

pub mod acquisition;
pub mod anomaly;
pub mod calculator;
pub mod characteristic;
pub mod correlation;
pub mod electrical;
pub mod events;
pub mod fatigue;
pub mod frequency;
pub mod norms;
pub mod pulse;
pub mod quality;
pub mod quantity;
pub mod resampling;
pub mod spectral_transfer;
pub mod statistics;
pub mod timedomain;
pub mod timefreq;
pub mod uncertainty;
pub mod vibration;

use crate::data::Channel;

/// Ein auszuwertendes Signal (äquidistant, physikalische Werte).
#[derive(Clone, Debug)]
pub struct Signal {
    pub name: String,
    pub unit: String,
    pub values: Vec<f64>,
    /// Abtastrate in Hz
    pub fs: f64,
    /// Startzeit in s
    pub t0: f64,
    /// z. B. „gefiltert: Butterworth Tiefpass 50 Hz“
    pub processing: Option<String>,
}

impl Signal {
    pub(crate) fn validate_time_axis(ch: &Channel, has_rate_override: bool) -> anyhow::Result<()> {
        anyhow::ensure!(
            ch.metadata.derivation.as_ref().is_none_or(|derivation| {
                !matches!(derivation.operation, crate::data::DerivationOperation::Resample { .. }) || ch.metadata.segments.len() <= 1
            }),
            tr!(
                "Der neu abgetastete Kanal enthält getrennte Aufnahmeblöcke. Bitte die Segmente einzeln auswerten.",
                "The resampled channel contains separate acquisition blocks. Analyze the segments individually."
            )
        );
        if let crate::data::XAxis::Explicit(x) = &ch.x {
            anyhow::ensure!(x.len() == ch.len(), "Channel '{}': X/Y lengths differ", ch.name);
            anyhow::ensure!(x.iter().all(|v| v.is_finite()), "Channel '{}': non-finite X coordinates", ch.name);
            if !has_rate_override {
                let regular = x.windows(2).next().is_none_or(|first| {
                    let step = first[1] - first[0];
                    step.is_finite()
                        && step > 0.0
                        && x.windows(2).all(|pair| {
                            let dt = pair[1] - pair[0];
                            // Relative tolerance plus coordinate rounding at large origins.
                            let tolerance = step.abs() * 1e-6 + pair[0].abs().max(pair[1].abs()) * f64::EPSILON * 4.0;
                            dt.is_finite() && dt > 0.0 && (dt - step).abs() <= tolerance
                        })
                });
                anyhow::ensure!(
                    regular,
                    "{}",
                    tr_fmt!(
                        "Kanal '{}': ungleichmäßige Zeitachse oder Segmentlücke. Für äquidistante Analysen zuerst die Aufnahmesegmente aufteilen; eine manuelle Abtastrate überschreibt die ursprünglichen Zeitabstände ausdrücklich.",
                        "Channel '{}': nonuniform time axis or acquisition gap. Split acquisition segments before uniform-sampling analysis; a manual sample-rate override explicitly replaces the original intervals.",
                        ch.name
                    )
                );
            }
        }
        Ok(())
    }

    pub fn from_channel(ch: &Channel, fs_override: Option<f64>) -> anyhow::Result<Self> {
        Self::validate_time_axis(ch, fs_override.is_some())?;
        let fs = fs_override.or(ch.sample_rate()).ok_or_else(|| {
            anyhow::anyhow!(tr_fmt!(
                "Kanal '{}': Abtastrate unbekannt – bitte manuell angeben (in der Oberfläche links unter „Kanaldetails“)",
                "Channel '{}': sampling rate unknown – please specify it (in the application under Channel details on the left)",
                ch.name
            ))
        })?;
        anyhow::ensure!(fs.is_finite() && fs > 0.0, tr_fmt!("Ungültige Abtastrate {fs}", "Invalid sampling rate {fs}"));
        let valid = |v: &f64| v.is_finite();
        let first = ch.values.iter().position(valid).unwrap_or(ch.len());
        let last = ch.values.iter().rposition(valid).unwrap_or(0);
        anyhow::ensure!(
            last > first,
            tr_fmt!("Kanal '{}' enthält zu wenige gültige Werte", "Channel '{}' has too few valid samples", ch.name)
        );
        let t0 = if fs_override.is_some() {
            ch.x_at(0) + first as f64 / fs
        } else {
            ch.x_at(first)
        };
        anyhow::ensure!(
            t0.is_finite() && (t0 + (last - first) as f64 / fs).is_finite(),
            tr_fmt!("Kanal '{}' hat keine gültige Zeitachse", "Channel '{}' has no valid time axis", ch.name)
        );

        // Randlücken abschneiden, innere Lücken überbrücken statt die Zeitachse zu stauchen.
        let samples = &ch.values[first..=last];
        let mut values = samples.to_vec();
        let mut previous = 0;
        let mut filled = 0;
        for (next, &end) in samples.iter().enumerate().skip(1).filter(|(_, v)| v.is_finite()) {
            let span = next - previous;
            let start = samples[previous];
            for (offset, sample) in values[previous + 1..next].iter_mut().enumerate() {
                let weight = (offset + 1) as f64 / span as f64;
                *sample = start * (1.0 - weight) + end * weight;
            }
            filled += span - 1;
            previous = next;
        }
        Ok(Self {
            name: ch.name.clone(),
            unit: ch.unit.clone(),
            values,
            fs,
            t0,
            processing: (filled > 0).then(|| tr_fmt!("{filled} Lückenwerte linear interpoliert", "{filled} missing samples linearly interpolated")),
        })
    }

    pub fn dt(&self) -> f64 {
        1.0 / self.fs
    }

    pub fn duration(&self) -> f64 {
        (self.values.len().saturating_sub(1)) as f64 / self.fs
    }

    pub fn time(&self) -> Vec<f64> {
        (0..self.values.len()).map(|i| self.t0 + i as f64 / self.fs).collect()
    }

    pub fn label(&self) -> String {
        let mut s = self.name.clone();
        if let Some(p) = &self.processing {
            s.push_str(&format!(" ({p})"));
        }
        s
    }

    pub fn unit_or(&self, fallback: &str) -> String {
        if self.unit.is_empty() { fallback.to_string() } else { self.unit.clone() }
    }

    pub fn y_label(&self) -> String {
        if self.unit.is_empty() {
            "Amplitude".into()
        } else {
            format!("Amplitude [{}]", self.unit)
        }
    }
}

/// Signal mit Zeitachse für Diagramme dezimiert.
pub fn time_series_plot(sig: &Signal, max_points: usize) -> crate::report::Series {
    let (x, y) = crate::dsp::decimate_minmax(&sig.time(), &sig.values, max_points);
    crate::report::Series::line(sig.label(), x, y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::XAxis;

    #[test]
    fn signal_preparation_keeps_timestamps_across_missing_values() {
        let channel = Channel {
            name: "Spannung".into(),
            unit: "V".into(),
            comment: String::new(),
            values: vec![f64::NAN, 1.0, f64::NAN, f64::NAN, 4.0, f64::INFINITY],
            x: XAxis::Uniform { dx: 0.25, x0: 2.0 },
            x_is_time: true,
            x_unit: "s".into(),
            source_x_unit: "s".into(),
            metadata: Default::default(),
        };
        let sig = Signal::from_channel(&channel, None).unwrap();
        assert_eq!(sig.time(), [2.25, 2.5, 2.75, 3.0]);
        for (actual, expected) in sig.values.iter().zip([1.0, 2.0, 3.0, 4.0]) {
            assert!((actual - expected).abs() < 1e-12);
        }
        assert_eq!(sig.processing.as_deref(), Some("2 Lückenwerte linear interpoliert"));

        let overridden = Signal::from_channel(&channel, Some(2.0)).unwrap();
        assert_eq!(overridden.time(), [2.5, 3.0, 3.5, 4.0]);
    }

    #[test]
    fn uniform_dsp_rejects_acquisition_gaps_unless_rate_is_explicitly_overridden() {
        let mut channel = Channel {
            name: "segmented".into(),
            unit: "A".into(),
            comment: String::new(),
            values: vec![0.0, 1.0, 2.0, 3.0],
            x: XAxis::Explicit(vec![0.0, 1.0, 100.0, 101.0]),
            x_is_time: true,
            x_unit: "s".into(),
            source_x_unit: "s".into(),
            metadata: Default::default(),
        };
        assert!(Signal::from_channel(&channel, None).is_err());
        let overridden = Signal::from_channel(&channel, Some(1.0)).unwrap();
        assert_eq!(overridden.time(), vec![0.0, 1.0, 2.0, 3.0]);
        channel.x = XAxis::Explicit(vec![0.0, 0.1, 0.2, 0.3]);
        assert!(Signal::from_channel(&channel, None).is_ok());
        channel.x = XAxis::Explicit(vec![0.0]);
        assert!(Signal::from_channel(&channel, Some(1.0)).is_err());
    }
}
