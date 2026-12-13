//! Korrelation über FFT – O(N log N) statt O(N²) wie `np.correlate`.

use super::fft::{C64, fft, ifft, next_pow2};

/// Kreuzkorrelation `r[lag] = Σ x[n+lag] · y[n]` für `lag = -(ny-1) ..= nx-1`.
/// Rückgabe: (Lags, Werte).
pub fn xcorr(x: &[f64], y: &[f64]) -> (Vec<i64>, Vec<f64>) {
    let (nx, ny) = (x.len(), y.len());
    if nx == 0 || ny == 0 {
        return (vec![], vec![]);
    }
    let m = next_pow2(nx + ny - 1);
    let mut a = vec![C64::new(0.0, 0.0); m];
    let mut b = vec![C64::new(0.0, 0.0); m];
    for (i, v) in x.iter().enumerate() {
        a[i].re = *v;
    }
    for (i, v) in y.iter().enumerate() {
        b[i].re = *v;
    }
    let (fa, fb) = (fft(&a), fft(&b));
    let prod: Vec<C64> = fa.iter().zip(&fb).map(|(p, q)| p * q.conj()).collect();
    let r = ifft(&prod);
    let mut lags = Vec::with_capacity(nx + ny - 1);
    let mut vals = Vec::with_capacity(nx + ny - 1);
    for lag in -(ny as i64 - 1)..=(nx as i64 - 1) {
        let idx = if lag >= 0 { lag as usize } else { (m as i64 + lag) as usize };
        lags.push(lag);
        vals.push(r[idx].re);
    }
    (lags, vals)
}

/// Normierte Autokorrelation (Lag ≥ 0), Mittelwert entfernt.
pub fn autocorr(x: &[f64]) -> Vec<f64> {
    if x.is_empty() {
        return Vec::new();
    }
    let xc = super::detrend_constant(x);
    let (lags, r) = xcorr(&xc, &xc);
    let zero = lags.iter().position(|&l| l == 0).unwrap_or(0);
    let r0 = r[zero];
    r[zero..].iter().map(|v| if r0 != 0.0 { v / r0 } else { 0.0 }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autocorrelation_handles_empty_and_constant_samples() {
        assert!(autocorr(&[]).is_empty());
        assert_eq!(autocorr(&[0.1; 100]), vec![0.0; 100]);
    }

    #[test]
    fn matches_direct_definition() {
        let x = [1.0, 2.0, 3.0, 0.5];
        let y = [0.0, 1.0, 0.5];
        let (lags, r) = xcorr(&x, &y);
        for (lag, v) in lags.iter().zip(&r) {
            let mut s = 0.0;
            for n in 0..y.len() as i64 {
                let i = n + lag;
                if i >= 0 && (i as usize) < x.len() {
                    s += x[i as usize] * y[n as usize];
                }
            }
            assert!((s - v).abs() < 1e-12, "lag {lag}: {s} vs {v}");
        }
    }
}
