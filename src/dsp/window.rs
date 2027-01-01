//! Fensterfunktionen.

use std::f64::consts::PI;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Window {
    Rectangular,
    Hann,
    Hamming,
    FlatTop,
}

impl Window {
    pub const ALL: [Window; 4] = [Window::Hann, Window::Hamming, Window::FlatTop, Window::Rectangular];

    pub fn name(self) -> &'static str {
        match self {
            Window::Rectangular => tr!("Rechteck", "Rectangular"),
            Window::Hann => "Hann",
            Window::Hamming => "Hamming",
            Window::FlatTop => "Flat-Top",
        }
    }

    /// Beträge `a_m` der Kosinussumme `Σ (−1)^m · a_m · cos(2πm·i/n)`.
    fn cosine_terms(self) -> &'static [f64] {
        match self {
            Window::Rectangular => &[1.0],
            Window::Hann => &[0.5, 0.5],
            Window::Hamming => &[0.54, 0.46],
            Window::FlatTop => &[0.21557895, 0.41663158, 0.277263158, 0.083578947, 0.006947368],
        }
    }

    /// Betrag des Fensterspektrums `offset` Linien neben dem Maximum, auf 1 normiert
    /// (Grenzfall langer Fenster).
    fn response(self, offset: f64) -> f64 {
        let sinc = |x: f64| if x.abs() < 1e-12 { 1.0 } else { (PI * x).sin() / (PI * x) };
        let terms = self.cosine_terms();
        let side = |(m, a): (usize, &f64)| 0.5 * a * (sinc(offset - m as f64) + sinc(offset + m as f64));
        ((terms[0] * sinc(offset) + terms.iter().enumerate().skip(1).map(side).sum::<f64>()) / terms[0]).abs()
    }

    /// Frequenzversatz (in Linien, −0,5 … 0,5) und wahre Amplitude eines Sinus, dessen
    /// größte Spektrallinie `center` mit den Nachbarn `left`/`right` gemessen wurde.
    /// Gleicht den Scalloping-Verlust aus (Hann bis −1,4 dB, Rechteck bis −3,9 dB).
    pub fn refine_line(self, left: f64, center: f64, right: f64) -> (f64, f64) {
        let asymmetry = (right - left).abs() / center;
        // Rundungsreste der Nachbarlinien bedeuten: genau auf der Linie
        if !asymmetry.is_finite() || asymmetry < 1e-9 {
            return (0.0, center);
        }
        // Die Asymmetrie der Nachbarlinien wächst für alle Fenster monoton mit dem Versatz.
        let (mut lo, mut hi) = (0.0, 0.5);
        for _ in 0..40 {
            let mid = 0.5 * (lo + hi);
            if (self.response(1.0 - mid) - self.response(1.0 + mid)) / self.response(mid) < asymmetry {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let offset: f64 = 0.5 * (lo + hi);
        (offset.copysign(right - left), center / self.response(offset))
    }

    /// Periodisches Fenster (wie `scipy.signal.get_window`, für Spektralanalyse).
    pub fn coefficients(self, n: usize) -> Vec<f64> {
        let nf = n as f64;
        (0..n)
            .map(|i| {
                let x = 2.0 * PI * i as f64 / nf;
                match self {
                    Window::Rectangular => 1.0,
                    Window::Hann => 0.5 - 0.5 * x.cos(),
                    Window::Hamming => 0.54 - 0.46 * x.cos(),
                    Window::FlatTop => {
                        0.21557895 - 0.41663158 * x.cos() + 0.277263158 * (2.0 * x).cos() - 0.083578947 * (3.0 * x).cos() + 0.006947368 * (4.0 * x).cos()
                    }
                }
            })
            .collect()
    }
}

pub fn hann(n: usize) -> Vec<f64> {
    Window::Hann.coefficients(n)
}
