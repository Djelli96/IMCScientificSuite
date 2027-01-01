//! Entwurf digitaler IIR-Filter (Butterworth, Tschebyscheff Typ I) als
//! Second-Order-Sections – entspricht `scipy.signal.butter/cheby1(..., output="sos")`.
//!
//! Ablauf: analoger Tiefpass-Prototyp (Pole/Nullstellen) → Frequenztransformation
//! (TP/HP/BP/BS) mit Vorverzerrung → bilineare Transformation → Aufteilung in Biquads.
//! SOS ist numerisch deutlich stabiler als die (b, a)-Form der alten Version, die bei
//! höheren Ordnungen und niedrigen Grenzfrequenzen instabil werden kann.

use std::f64::consts::PI;

use anyhow::{Result, bail, ensure};
use num_complex::Complex64 as C;

/// Ein Biquad: `[b0, b1, b2, a0(=1), a1, a2]`
pub type Sos = [f64; 6];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Prototype {
    Butterworth,
    /// Welligkeit im Durchlassbereich in dB
    Chebyshev1(f64),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Band {
    Lowpass(f64),
    Highpass(f64),
    Bandpass(f64, f64),
    Bandstop(f64, f64),
}

struct Zpk {
    z: Vec<C>,
    p: Vec<C>,
    k: f64,
}

fn prototype(order: usize, proto: Prototype) -> Zpk {
    let n = order as f64;
    let m: Vec<f64> = (0..order).map(|i| -(n - 1.0) + 2.0 * i as f64).collect();
    match proto {
        Prototype::Butterworth => {
            let p = m.iter().map(|&mi| -(C::new(0.0, PI * mi / (2.0 * n))).exp()).collect();
            Zpk { z: vec![], p, k: 1.0 }
        }
        Prototype::Chebyshev1(rp) => {
            let eps = (10f64.powf(0.1 * rp) - 1.0).sqrt();
            let mu = (1.0 / eps).asinh() / n;
            let p: Vec<C> = m.iter().map(|&mi| -(C::new(mu, PI * mi / (2.0 * n))).sinh()).collect();
            let mut k = p.iter().fold(C::new(1.0, 0.0), |acc, pi| acc * (-pi)).re;
            if order.is_multiple_of(2) {
                k /= (1.0 + eps * eps).sqrt();
            }
            Zpk { z: vec![], p, k }
        }
    }
}

fn lp2lp(f: Zpk, wo: f64) -> Zpk {
    let deg = f.p.len() as i32 - f.z.len() as i32;
    Zpk {
        z: f.z.iter().map(|z| z * wo).collect(),
        p: f.p.iter().map(|p| p * wo).collect(),
        k: f.k * wo.powi(deg),
    }
}

fn lp2hp(f: Zpk, wo: f64) -> Zpk {
    let deg = f.p.len() - f.z.len();
    let mut z: Vec<C> = f.z.iter().map(|z| wo / z).collect();
    let p: Vec<C> = f.p.iter().map(|p| wo / p).collect();
    z.extend(std::iter::repeat_n(C::new(0.0, 0.0), deg));
    let num = f.z.iter().fold(C::new(1.0, 0.0), |a, z| a * (-z));
    let den = f.p.iter().fold(C::new(1.0, 0.0), |a, p| a * (-p));
    Zpk { z, p, k: f.k * (num / den).re }
}

fn lp2bp(f: Zpk, wo: f64, bw: f64) -> Zpk {
    let deg = f.p.len() - f.z.len();
    let tr = |v: &C| -> (C, C) {
        let s = v * (bw / 2.0);
        let r = (s * s - wo * wo).sqrt();
        (s + r, s - r)
    };
    let mut z = Vec::new();
    for v in &f.z {
        let (a, b) = tr(v);
        z.push(a);
        z.push(b);
    }
    let mut p = Vec::new();
    for v in &f.p {
        let (a, b) = tr(v);
        p.push(a);
        p.push(b);
    }
    z.extend(std::iter::repeat_n(C::new(0.0, 0.0), deg));
    Zpk {
        z,
        p,
        k: f.k * bw.powi(deg as i32),
    }
}

fn lp2bs(f: Zpk, wo: f64, bw: f64) -> Zpk {
    let deg = f.p.len() - f.z.len();
    let tr = |v: &C| -> (C, C) {
        let s = (bw / 2.0) / v;
        let r = (s * s - wo * wo).sqrt();
        (s + r, s - r)
    };
    let mut z = Vec::new();
    for v in &f.z {
        let (a, b) = tr(v);
        z.push(a);
        z.push(b);
    }
    let mut p = Vec::new();
    for v in &f.p {
        let (a, b) = tr(v);
        p.push(a);
        p.push(b);
    }
    for _ in 0..deg {
        z.push(C::new(0.0, wo));
        z.push(C::new(0.0, -wo));
    }
    let num = f.z.iter().fold(C::new(1.0, 0.0), |a, z| a * (-z));
    let den = f.p.iter().fold(C::new(1.0, 0.0), |a, p| a * (-p));
    Zpk { z, p, k: f.k * (num / den).re }
}

fn bilinear(f: Zpk, fs: f64) -> Zpk {
    let fs2 = 2.0 * fs;
    let deg = f.p.len() - f.z.len();
    let mut z: Vec<C> = f.z.iter().map(|z| (fs2 + z) / (fs2 - z)).collect();
    let p: Vec<C> = f.p.iter().map(|p| (fs2 + p) / (fs2 - p)).collect();
    z.extend(std::iter::repeat_n(C::new(-1.0, 0.0), deg));
    let num = f.z.iter().fold(C::new(1.0, 0.0), |a, z| a * (fs2 - z));
    let den = f.p.iter().fold(C::new(1.0, 0.0), |a, p| a * (fs2 - p));
    Zpk { z, p, k: f.k * (num / den).re }
}

/// Teilt Pole/Nullstellen in Biquads auf. Pole mit größtem Betrag (nahe Einheitskreis)
/// werden mit den nächstgelegenen Nullstellen gepaart.
fn zpk2sos(f: Zpk) -> Vec<Sos> {
    let mut poles = f.p.clone();
    let mut zeros = f.z.clone();
    // Konjugiert-komplexe Paare bilden
    let mut pairs: Vec<(C, Option<C>)> = Vec::new();
    poles.sort_by(|a, b| a.im.abs().total_cmp(&b.im.abs()));
    let mut used = vec![false; poles.len()];
    let mut reals = Vec::new();
    for i in 0..poles.len() {
        if used[i] {
            continue;
        }
        if poles[i].im.abs() < 1e-10 {
            reals.push(C::new(poles[i].re, 0.0));
            used[i] = true;
            continue;
        }
        // Partner = konjugierter Pol
        let j = (0..poles.len())
            .filter(|&j| j != i && !used[j])
            .min_by(|&a, &b| (poles[a] - poles[i].conj()).norm().total_cmp(&(poles[b] - poles[i].conj()).norm()));
        used[i] = true;
        if let Some(j) = j {
            used[j] = true;
        }
        let pi = if poles[i].im >= 0.0 { poles[i] } else { poles[i].conj() };
        pairs.push((pi, Some(pi.conj())));
    }
    reals.sort_by(|a, b| a.re.total_cmp(&b.re));
    let mut it = reals.chunks(2);
    for ch in it.by_ref() {
        pairs.push((ch[0], ch.get(1).copied()));
    }
    // Die Pole nahe am Einheitskreis wählen ihre Nullstellen zuerst (wie scipy). Sonst
    // verbrauchen entfernte Pole z. B. die Nullstellen bei z = 1, und die Biquads der
    // tiefen Bandgrenze bekommen eine riesige Zwischenverstärkung.
    pairs.sort_by(|a, b| b.0.norm().total_cmp(&a.0.norm()));

    let mut sos = Vec::new();
    for (p1, p2) in pairs {
        let n_z = if p2.is_some() { 2 } else { 1 };
        let nearest = |zs: &[C], t: C| -> usize {
            zs.iter()
                .enumerate()
                .min_by(|a, b| (a.1 - t).norm().total_cmp(&(b.1 - t).norm()))
                .map(|(i, _)| i)
                .unwrap()
        };
        let mut zsel = Vec::new();
        if !zeros.is_empty() {
            let z0 = zeros.remove(nearest(&zeros, p1));
            zsel.push(z0);
            if n_z == 2 && !zeros.is_empty() {
                // komplexe Nullstelle: konjugierten Partner nehmen, sonst nächste
                let target = if z0.im.abs() > 1e-10 { z0.conj() } else { p1 };
                zsel.push(zeros.remove(nearest(&zeros, target)));
            }
        }
        let (b, a) = match p2 {
            Some(p2) => {
                let a = [1.0, -(p1 + p2).re, (p1 * p2).re];
                let b = match zsel.as_slice() {
                    [z1, z2] => [1.0, -(z1 + z2).re, (z1 * z2).re],
                    [z1] => [1.0, -z1.re, 0.0],
                    _ => [1.0, 0.0, 0.0],
                };
                (b, a)
            }
            None => {
                let a = [1.0, -p1.re, 0.0];
                let b = match zsel.as_slice() {
                    [z1, ..] => [1.0, -z1.re, 0.0],
                    _ => [1.0, 0.0, 0.0],
                };
                (b, a)
            }
        };
        sos.push([b[0], b[1], b[2], a[0], a[1], a[2]]);
    }
    // Ausgabereihenfolge wie scipy: Pole nahe am Einheitskreis zuletzt
    sos.reverse();
    if let Some(first) = sos.first_mut() {
        first[0] *= f.k;
        first[1] *= f.k;
        first[2] *= f.k;
    }
    sos
}

/// Entwirft ein digitales Filter. Frequenzen in Hz, `fs` Abtastrate in Hz.
pub fn design(order: usize, proto: Prototype, band: Band, fs: f64) -> Result<Vec<Sos>> {
    ensure!(
        (1..=20).contains(&order),
        tr!("Filterordnung muss zwischen 1 und 20 liegen", "Filter order must be between 1 and 20")
    );
    ensure!(
        fs.is_finite() && fs > 0.0,
        tr!("Abtastrate muss endlich und positiv sein", "Sampling rate must be finite and positive")
    );
    if let Prototype::Chebyshev1(ripple) = proto {
        ensure!(
            ripple.is_finite() && ripple > 0.0,
            tr!("Welligkeit muss endlich und positiv sein", "Ripple must be finite and positive")
        );
    }
    let nyq = fs / 2.0;
    let check = |f: f64, name: &str| -> Result<()> {
        if !(f > 0.0 && f < nyq) {
            bail!(tr_fmt!(
                "{name} = {f} Hz muss zwischen 0 und der Nyquist-Frequenz {nyq} Hz liegen",
                "{name} = {f} Hz must be between 0 and the Nyquist frequency {nyq} Hz"
            ));
        }
        Ok(())
    };
    // Vorverzerrung mit fs_d = 2 (normierte Frequenzen wie scipy)
    let fs_d = 2.0;
    let warp = |f: f64| 2.0 * fs_d * (PI * (f / nyq) / fs_d).tan();
    let proto_zpk = prototype(order, proto);
    let analog = match band {
        Band::Lowpass(fc) => {
            check(fc, tr!("Grenzfrequenz", "Cutoff frequency"))?;
            lp2lp(proto_zpk, warp(fc))
        }
        Band::Highpass(fc) => {
            check(fc, tr!("Grenzfrequenz", "Cutoff frequency"))?;
            lp2hp(proto_zpk, warp(fc))
        }
        Band::Bandpass(f1, f2) | Band::Bandstop(f1, f2) => {
            check(f1, tr!("Untere Grenzfrequenz", "Lower cutoff frequency"))?;
            check(f2, tr!("Obere Grenzfrequenz", "Upper cutoff frequency"))?;
            ensure!(
                f1 < f2,
                tr!(
                    "Untere Grenzfrequenz muss kleiner als die obere sein",
                    "Lower cutoff frequency must be below upper cutoff frequency"
                )
            );
            let (w1, w2) = (warp(f1), warp(f2));
            let wo = (w1 * w2).sqrt();
            if matches!(band, Band::Bandpass(..)) {
                lp2bp(proto_zpk, wo, w2 - w1)
            } else {
                lp2bs(proto_zpk, wo, w2 - w1)
            }
        }
    };
    Ok(zpk2sos(bilinear(analog, fs_d)))
}

/// Betrag des Frequenzgangs bei `f` Hz.
pub fn magnitude(sos: &[Sos], f: f64, fs: f64) -> f64 {
    let w = 2.0 * PI * f / fs;
    let z1 = C::new(0.0, -w).exp();
    let z2 = z1 * z1;
    sos.iter()
        .map(|s| ((s[0] + s[1] * z1 + s[2] * z2) / (s[3] + s[4] * z1 + s[5] * z2)).norm())
        .product()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_design_rejects_infinite_rate_and_invalid_ripple() {
        let band = Band::Lowpass(100.0);
        assert!(design(4, Prototype::Butterworth, band, f64::INFINITY).is_err());
        for ripple in [0.0, -0.5, f64::NAN, f64::INFINITY] {
            assert!(design(4, Prototype::Chebyshev1(ripple), band, 1000.0).is_err());
        }
    }

    fn db(x: f64) -> f64 {
        20.0 * x.log10()
    }

    #[test]
    fn butter_lowpass_response() {
        let s = design(4, Prototype::Butterworth, Band::Lowpass(100.0), 1000.0).unwrap();
        assert_eq!(s.len(), 2);
        assert!((magnitude(&s, 0.0, 1000.0) - 1.0).abs() < 1e-9);
        assert!((db(magnitude(&s, 100.0, 1000.0)) + 3.0103).abs() < 0.01);
        assert!(magnitude(&s, 400.0, 1000.0) < 1e-3);
    }

    #[test]
    fn butter_highpass_and_bandpass() {
        let hp = design(5, Prototype::Butterworth, Band::Highpass(50.0), 1000.0).unwrap();
        assert!((magnitude(&hp, 499.9, 1000.0) - 1.0).abs() < 1e-3);
        assert!((db(magnitude(&hp, 50.0, 1000.0)) + 3.0103).abs() < 0.01);
        let bp = design(4, Prototype::Butterworth, Band::Bandpass(50.0, 200.0), 1000.0).unwrap();
        assert!((db(magnitude(&bp, 50.0, 1000.0)) + 3.0103).abs() < 0.02);
        assert!((db(magnitude(&bp, 200.0, 1000.0)) + 3.0103).abs() < 0.02);
        let fc = (warp_center(50.0, 200.0, 1000.0)).max(1.0);
        assert!((magnitude(&bp, fc, 1000.0) - 1.0).abs() < 1e-6);
        let bs = design(2, Prototype::Butterworth, Band::Bandstop(45.0, 55.0), 1000.0).unwrap();
        assert!(magnitude(&bs, 50.0, 1000.0) < 0.05);
        assert!((magnitude(&bs, 0.0, 1000.0) - 1.0).abs() < 1e-6);
    }

    fn warp_center(f1: f64, f2: f64, fs: f64) -> f64 {
        let w = |f: f64| (PI * f / fs).tan();
        let wc = (w(f1) * w(f2)).sqrt();
        wc.atan() * fs / PI
    }

    #[test]
    fn cheby_ripple() {
        let s = design(4, Prototype::Chebyshev1(0.5), Band::Lowpass(100.0), 1000.0).unwrap();
        // Ordnung gerade → DC-Verstärkung = -rp dB
        assert!((db(magnitude(&s, 0.0, 1000.0)) + 0.5).abs() < 1e-6);
        assert!((db(magnitude(&s, 100.0, 1000.0)) + 0.5).abs() < 1e-3);
    }

    #[test]
    fn invalid_cutoff() {
        assert!(design(4, Prototype::Butterworth, Band::Lowpass(600.0), 1000.0).is_err());
    }
}
