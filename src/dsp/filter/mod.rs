//! Digitale Filter.

pub mod design;
pub mod smooth;
pub mod sos;

use anyhow::Result;

pub use design::{Band, Prototype};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterKind {
    ButterLowpass,
    ButterHighpass,
    ButterBandpass,
    ButterBandstop,
    ChebyLowpass,
    ChebyHighpass,
    ChebyBandpass,
    Median,
    SavitzkyGolay,
    MovingAverage,
}

impl FilterKind {
    pub const ALL: [FilterKind; 10] = [
        FilterKind::ButterLowpass,
        FilterKind::ButterHighpass,
        FilterKind::ButterBandpass,
        FilterKind::ButterBandstop,
        FilterKind::ChebyLowpass,
        FilterKind::ChebyHighpass,
        FilterKind::ChebyBandpass,
        FilterKind::Median,
        FilterKind::SavitzkyGolay,
        FilterKind::MovingAverage,
    ];

    pub fn name(self) -> &'static str {
        match self {
            FilterKind::ButterLowpass => tr!("Butterworth Tiefpass", "Butterworth low-pass"),
            FilterKind::ButterHighpass => tr!("Butterworth Hochpass", "Butterworth high-pass"),
            FilterKind::ButterBandpass => tr!("Butterworth Bandpass", "Butterworth band-pass"),
            FilterKind::ButterBandstop => tr!("Butterworth Bandsperre (z. B. 50 Hz)", "Butterworth band-stop (e.g. 50 Hz)"),
            FilterKind::ChebyLowpass => tr!("Tschebyscheff I Tiefpass", "Chebyshev I low-pass"),
            FilterKind::ChebyHighpass => tr!("Tschebyscheff I Hochpass", "Chebyshev I high-pass"),
            FilterKind::ChebyBandpass => tr!("Tschebyscheff I Bandpass", "Chebyshev I band-pass"),
            FilterKind::Median => "Median",
            FilterKind::SavitzkyGolay => "Savitzky-Golay",
            FilterKind::MovingAverage => tr!("Gleitender Mittelwert", "Moving average"),
        }
    }

    pub fn needs_second_freq(self) -> bool {
        matches!(self, FilterKind::ButterBandpass | FilterKind::ButterBandstop | FilterKind::ChebyBandpass)
    }

    pub fn uses_frequency(self) -> bool {
        !matches!(self, FilterKind::Median | FilterKind::SavitzkyGolay | FilterKind::MovingAverage)
    }

    pub fn is_chebyshev(self) -> bool {
        matches!(self, FilterKind::ChebyLowpass | FilterKind::ChebyHighpass | FilterKind::ChebyBandpass)
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FilterSpec {
    pub kind: FilterKind,
    #[serde(with = "crate::data::metadata::scalar")]
    pub f1: f64,
    #[serde(with = "crate::data::metadata::scalar")]
    pub f2: f64,
    /// Ordnung (IIR) bzw. Kernel-/Fensterlänge (Median, SG, Mittelwert)
    pub order: usize,
    /// Savitzky-Golay: Polynomordnung
    pub poly: usize,
    /// Tschebyscheff: Welligkeit in dB
    #[serde(with = "crate::data::metadata::scalar")]
    pub ripple_db: f64,
}

impl Default for FilterSpec {
    fn default() -> Self {
        Self {
            kind: FilterKind::ButterLowpass,
            f1: 50.0,
            f2: 200.0,
            order: 4,
            poly: 3,
            ripple_db: 0.5,
        }
    }
}

impl FilterSpec {
    pub fn describe(&self) -> String {
        match self.kind {
            FilterKind::Median => format!("Median, Kernel {}", self.order),
            FilterKind::SavitzkyGolay => tr_fmt!(
                "Savitzky-Golay, Fenster {}, Polynom {}",
                "Savitzky–Golay, window {}, polynomial order {}",
                self.order,
                self.poly
            ),
            FilterKind::MovingAverage => tr_fmt!("Gleitender Mittelwert über {} Werte", "Moving average over {} samples", self.order),
            k if k.needs_second_freq() => tr_fmt!(
                "{}, {}–{} Hz, Ordnung {}{}",
                "{}, {}–{} Hz, order {}{}",
                k.name(),
                self.f1,
                self.f2,
                self.order,
                self.zero_phase_note()
            ),
            k => tr_fmt!(
                "{}, {} Hz, Ordnung {}{}",
                "{}, {} Hz, order {}{}",
                k.name(),
                self.f1,
                self.order,
                self.zero_phase_note()
            ),
        }
    }

    /// `sosfiltfilt` wendet den Amplitudengang zweimal an: Dämpfung (auch an der
    /// Grenzfrequenz) und wirksame Ordnung verdoppeln sich gegenüber dem Entwurf.
    fn zero_phase_note(&self) -> String {
        let cutoff_db = if self.kind.is_chebyshev() { 2.0 * self.ripple_db } else { 6.0 };
        tr_fmt!(
            " (nullphasig vorwärts/rückwärts: −{cutoff_db} dB bei der Grenzfrequenz, wirksame Ordnung {})",
            " (zero-phase forward/backward: −{cutoff_db} dB at cutoff, effective order {})",
            2 * self.order
        )
    }

    pub fn apply(&self, x: &[f64], fs: f64) -> Result<Vec<f64>> {
        let proto = if self.kind.is_chebyshev() {
            Prototype::Chebyshev1(self.ripple_db)
        } else {
            Prototype::Butterworth
        };
        let band = match self.kind {
            FilterKind::ButterLowpass | FilterKind::ChebyLowpass => Band::Lowpass(self.f1),
            FilterKind::ButterHighpass | FilterKind::ChebyHighpass => Band::Highpass(self.f1),
            FilterKind::ButterBandpass | FilterKind::ChebyBandpass => Band::Bandpass(self.f1, self.f2),
            FilterKind::ButterBandstop => Band::Bandstop(self.f1, self.f2),
            FilterKind::Median => return smooth::median(x, self.order),
            FilterKind::SavitzkyGolay => return smooth::savitzky_golay(x, self.order, self.poly),
            FilterKind::MovingAverage => return Ok(smooth::moving_average(x, self.order)),
        };
        let sos = design::design(self.order, proto, band, fs)?;
        sos::sosfiltfilt(&sos, x)
    }
}

/// Bequeme Hilfsfunktionen für Analysemodule.
pub fn lowpass(x: &[f64], fs: f64, fc: f64, order: usize) -> Result<Vec<f64>> {
    sos::sosfiltfilt(&design::design(order, Prototype::Butterworth, Band::Lowpass(fc), fs)?, x)
}

pub fn highpass(x: &[f64], fs: f64, fc: f64, order: usize) -> Result<Vec<f64>> {
    sos::sosfiltfilt(&design::design(order, Prototype::Butterworth, Band::Highpass(fc), fs)?, x)
}

pub fn bandpass(x: &[f64], fs: f64, f1: f64, f2: f64, order: usize) -> Result<Vec<f64>> {
    sos::sosfiltfilt(&design::design(order, Prototype::Butterworth, Band::Bandpass(f1, f2), fs)?, x)
}
