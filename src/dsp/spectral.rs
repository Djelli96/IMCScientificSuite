//! Spektralschätzung: Welch-PSD, Spektrogramm und STFT (an SciPy angelehnt).

use anyhow::{Result, ensure};

use super::fft::{C64, rfft, rfftfreq};
use super::window::Window;

#[derive(Clone, Debug, Default)]
pub struct Psd {
    pub freq: Vec<f64>,
    /// Leistungsdichte in Einheit²/Hz
    pub psd: Vec<f64>,
    pub nperseg: usize,
}

pub(crate) fn segment_length(samples: usize, requested: usize) -> usize {
    requested.min(samples).max(4)
}

/// Welch-Verfahren: Segmente mit 50 % Überlappung, Mittelwert je Segment entfernt,
/// einseitige Dichte (Einheit²/Hz). `nperseg` wird bei kurzen Signalen verkleinert.
pub fn welch(x: &[f64], fs: f64, nperseg: usize, window: Window) -> Psd {
    let noverlap = segment_length(x.len(), nperseg) / 2;
    welch_with_overlap(x, fs, nperseg, window, noverlap)
}

/// Welch-PSD mit einer Überlappung von `noverlap` Samples je Segment.
pub fn welch_with_overlap(x: &[f64], fs: f64, nperseg: usize, window: Window, noverlap: usize) -> Psd {
    let n = x.len();
    if n < 4 {
        return Psd::default();
    }
    let nperseg = segment_length(n, nperseg);
    let step = nperseg - noverlap.min(nperseg - 1);
    let w = window.coefficients(nperseg);
    let scale = 1.0 / (fs * w.iter().map(|v| v * v).sum::<f64>());
    let nfreq = nperseg / 2 + 1;
    let mut acc = vec![0.0; nfreq];
    let mut count = 0usize;
    let mut start = 0;
    while start + nperseg <= n {
        let seg = &x[start..start + nperseg];
        let m = super::mean(seg);
        let xs: Vec<f64> = seg.iter().zip(&w).map(|(v, wi)| (v - m) * wi).collect();
        for (a, c) in acc.iter_mut().zip(rfft(&xs)) {
            *a += c.norm_sqr();
        }
        count += 1;
        start += step;
    }
    let mut psd: Vec<f64> = acc.iter().map(|v| v * scale / count as f64).collect();
    // einseitig: alle Bins außer DC (und Nyquist bei gerader Länge) verdoppeln
    let last = if nperseg.is_multiple_of(2) { nfreq - 1 } else { nfreq };
    for v in psd.iter_mut().take(last).skip(1) {
        *v *= 2.0;
    }
    Psd {
        freq: rfftfreq(nperseg, fs),
        psd,
        nperseg,
    }
}

#[derive(Clone, Debug, Default)]
pub struct TimeFreq {
    pub freq: Vec<f64>,
    pub time: Vec<f64>,
    /// `values[f][t]`
    pub values: Vec<Vec<f64>>,
}

/// Spektrogramm (Leistungsdichte je Segment), `noverlap` Werte Überlappung.
pub fn spectrogram(x: &[f64], fs: f64, nperseg: usize, noverlap: usize) -> TimeFreq {
    let n = x.len();
    let nperseg = segment_length(n, nperseg);
    let noverlap = noverlap.min(nperseg - 1);
    let step = nperseg - noverlap;
    let w = Window::Hann.coefficients(nperseg);
    let scale = 1.0 / (fs * w.iter().map(|v| v * v).sum::<f64>());
    let nfreq = nperseg / 2 + 1;
    let mut cols: Vec<Vec<f64>> = Vec::new();
    let mut time = Vec::new();
    let mut start = 0;
    while start + nperseg <= n {
        let seg = &x[start..start + nperseg];
        let m = super::mean(seg);
        let xs: Vec<f64> = seg.iter().zip(&w).map(|(v, wi)| (v - m) * wi).collect();
        let mut col: Vec<f64> = rfft(&xs).iter().map(|c| c.norm_sqr() * scale).collect();
        let last = if nperseg.is_multiple_of(2) { nfreq - 1 } else { nfreq };
        for v in col.iter_mut().take(last).skip(1) {
            *v *= 2.0;
        }
        cols.push(col);
        time.push((start as f64 + nperseg as f64 / 2.0) / fs);
        start += step;
    }
    TimeFreq {
        freq: rfftfreq(nperseg, fs),
        time,
        values: transpose(&cols, nfreq),
    }
}

/// Kurzzeit-Fourier-Transformation (Betrag) mit Null-Auffüllung an den Rändern wie
/// `scipy.signal.stft(boundary="zeros")`. Einseitig skaliert: Eine Sinusschwingung mit
/// Scheitelwert A ergibt A (SciPy liefert A/2); DC und Nyquist werden nicht verdoppelt.
pub fn stft(x: &[f64], fs: f64, nperseg: usize, noverlap: usize) -> TimeFreq {
    if x.is_empty() {
        return TimeFreq::default();
    }
    let nperseg = segment_length(x.len(), nperseg);
    let noverlap = noverlap.min(nperseg - 1);
    let half = nperseg / 2;
    let mut padded = vec![0.0; half];
    padded.extend_from_slice(x);
    padded.extend(std::iter::repeat_n(0.0, half));
    let step = nperseg - noverlap;
    let rem = (padded.len() - nperseg) % step;
    if rem != 0 {
        padded.extend(std::iter::repeat_n(0.0, step - rem));
    }
    let w = Window::Hann.coefficients(nperseg);
    let wsum: f64 = w.iter().sum();
    let nfreq = nperseg / 2 + 1;
    let mut cols = Vec::new();
    let mut time = Vec::new();
    let mut start = 0;
    while start + nperseg <= padded.len() {
        let xs: Vec<f64> = padded[start..start + nperseg].iter().zip(&w).map(|(v, wi)| v * wi).collect();
        let spec: Vec<C64> = rfft(&xs);
        let one_sided = |k: usize| if k == 0 || 2 * k == nperseg { 1.0 } else { 2.0 };
        cols.push(spec.iter().enumerate().map(|(k, c)| one_sided(k) * c.norm() / wsum).collect::<Vec<f64>>());
        time.push(start as f64 / fs);
        start += step;
    }
    TimeFreq {
        freq: rfftfreq(nperseg, fs),
        time,
        values: transpose(&cols, nfreq),
    }
}

fn transpose(cols: &[Vec<f64>], nfreq: usize) -> Vec<Vec<f64>> {
    (0..nfreq).map(|f| cols.iter().map(|c| c[f]).collect()).collect()
}

/// Mittlere Leistung (Einheit²) im Band `[f1, f2]` ohne DC-Linie. Jede Linie steht für
/// das Intervall ± df/2 (an Nyquist halb so breit) und zählt anteilig zur Überdeckung.
pub(crate) fn band_mean_square(psd: &Psd, f1: f64, f2: f64) -> f64 {
    let n = psd.freq.len();
    if n < 2 {
        return 0.0;
    }
    let df = psd.freq[1] - psd.freq[0];
    let has_nyquist_bin = psd.nperseg == 2 * (n - 1);
    let mut power = 0.0;
    for (k, (&f, &p)) in psd.freq.iter().zip(&psd.psd).enumerate().skip(1) {
        let lo = f - 0.5 * df;
        let hi = if has_nyquist_bin && k == n - 1 { f } else { f + 0.5 * df };
        power += p * df * (hi.min(f2) - lo.max(f1)).max(0.0) / (hi - lo);
    }
    power
}

/// Terz- bzw. Oktavbandspektrum (Basis 10, nach IEC 61260) aus einer PSD.
/// Rückgabe: Mittenfrequenzen und Effektivwert je Band.
pub fn fractional_octave_bands(psd: &Psd, fraction: usize, fmin: f64, fmax: f64) -> Result<Vec<(f64, f64)>> {
    ensure!(
        fmin.is_finite() && fmax.is_finite() && fmin > 0.0 && fmax > fmin,
        tr!(
            "Oktavband-Grenzen müssen endlich, positiv und aufsteigend sein",
            "Octave band limits must be finite, positive, and increasing"
        )
    );
    let g = 10f64.powf(3.0 / 10.0);
    let b = fraction.max(1) as f64;
    let df = if psd.freq.len() > 1 { psd.freq[1] - psd.freq[0] } else { return Ok(vec![]) };
    let mut out = Vec::new();
    // Bandindizes x mit fm = 1000 * G^(x/b)
    // (Toleranz: eine Grenze genau auf einer Mittenfrequenz darf nicht an Rundung scheitern)
    let x_min = (b * (fmin / 1000.0).ln() / g.ln() - 1e-9).ceil() as i32;
    let x_max = (b * (fmax / 1000.0).ln() / g.ln() + 1e-9).floor() as i32;
    for xi in x_min..=x_max {
        let fm = 1000.0 * g.powf(xi as f64 / b);
        let (f1, f2) = (fm * g.powf(-0.5 / b), fm * g.powf(0.5 / b));
        if f2 - f1 < df {
            continue; // Auflösung zu grob für dieses Band
        }
        out.push((fm, band_mean_square(psd, f1, f2).sqrt()));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    #[test]
    fn fractional_octaves_reject_nonpositive_or_reversed_bounds() {
        let psd = Psd::default();
        assert!(fractional_octave_bands(&psd, 3, 0.0, 100.0).is_err());
        assert!(fractional_octave_bands(&psd, 3, 100.0, 10.0).is_err());
        assert!(fractional_octave_bands(&psd, 3, 10.0, f64::INFINITY).is_err());
    }

    #[test]
    fn welch_white_noise_variance() {
        // Parseval: ∫PSD df ≈ Varianz
        let fs = 1000.0;
        let mut s = 12345u64;
        let x: Vec<f64> = (0..20000)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                (s as f64 / u64::MAX as f64) - 0.5
            })
            .collect();
        let p = welch(&x, fs, 1024, Window::Hann);
        let df = p.freq[1] - p.freq[0];
        let total: f64 = p.psd.iter().sum::<f64>() * df;
        let var = 1.0 / 12.0;
        assert!((total - var).abs() / var < 0.05, "total={total}");
    }

    #[test]
    fn welch_sine_power() {
        let fs = 1000.0;
        let x: Vec<f64> = (0..8192).map(|i| 2.0 * (2.0 * PI * 100.0 * i as f64 / fs).sin()).collect();
        let p = welch(&x, fs, 1024, Window::Hann);
        let df = p.freq[1] - p.freq[0];
        let total: f64 = p.psd.iter().sum::<f64>() * df;
        assert!((total - 2.0).abs() < 0.05, "Leistung {total} (erwartet A²/2 = 2)");
    }
}
