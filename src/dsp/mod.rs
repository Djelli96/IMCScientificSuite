//! Grundbausteine der Signalverarbeitung (fachneutral).

pub mod correlation;
pub mod cwt;
pub mod fft;
pub mod filter;
pub mod hilbert;
pub mod integrate;
pub mod peaks;
pub mod special;
pub mod spectral;
pub mod window;

/// Entfernt nicht-endliche Werte (NaN/Inf).
pub fn finite(x: &[f64]) -> Vec<f64> {
    x.iter().copied().filter(|v| v.is_finite()).collect()
}

pub fn mean(x: &[f64]) -> f64 {
    let Some(&first) = x.first() else {
        return f64::NAN;
    };
    // Ein Rundungsrest beim Mittelwert eines konstanten Signals würde z. B.
    // nach der Fensterung in FFT und Welch-PSD als Wechselanteil erscheinen.
    if x.iter().all(|&value| value == first) {
        return first;
    }
    x.iter().sum::<f64>() / x.len() as f64
}

pub fn rms(x: &[f64]) -> f64 {
    if x.is_empty() {
        f64::NAN
    } else {
        (x.iter().map(|v| v * v).sum::<f64>() / x.len() as f64).sqrt()
    }
}

pub fn max_abs(x: &[f64]) -> f64 {
    x.iter().fold(0.0f64, |m, v| m.max(v.abs()))
}

pub fn min_max(x: &[f64]) -> (f64, f64) {
    x.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &v| (lo.min(v), hi.max(v)))
}

/// Entfernt den Mittelwert.
pub fn detrend_constant(x: &[f64]) -> Vec<f64> {
    let m = mean(x);
    x.iter().map(|v| v - m).collect()
}

/// Entfernt einen linearen Trend (Least Squares).
pub fn detrend_linear(x: &[f64]) -> Vec<f64> {
    if x.len() < 2 {
        return x.to_vec();
    }
    let (slope, icpt) = linear_fit(x);
    x.iter().enumerate().map(|(i, v)| v - (icpt + slope * i as f64)).collect()
}

/// Lineare Regression über den Index: `(steigung, achsenabschnitt)`.
pub fn linear_fit(y: &[f64]) -> (f64, f64) {
    let n = y.len() as f64;
    if y.len() < 2 {
        return (0.0, y.first().copied().unwrap_or(0.0));
    }
    let mx = (n - 1.0) / 2.0;
    let my = mean(y);
    let mut sxy = 0.0;
    let mut sxx = 0.0;
    for (i, v) in y.iter().enumerate() {
        let dx = i as f64 - mx;
        sxy += dx * (v - my);
        sxx += dx * dx;
    }
    let slope = if sxx > 0.0 { sxy / sxx } else { 0.0 };
    (slope, my - slope * mx)
}

/// Min/Max-Dezimierung für die Darstellung: Spitzen bleiben sichtbar.
pub fn decimate_minmax(x: &[f64], y: &[f64], max_points: usize) -> (Vec<f64>, Vec<f64>) {
    let n = y.len().min(x.len());
    if n <= max_points || max_points < 4 {
        return (x[..n].to_vec(), y[..n].to_vec());
    }
    let buckets = max_points / 2;
    // Ganzzahlige Grenzen, damit auch der letzte Messwert sicher erfasst wird.
    let boundary = |i: usize| (i as u128 * n as u128 / buckets as u128) as usize;
    let mut xs = Vec::with_capacity(max_points);
    let mut ys = Vec::with_capacity(max_points);
    for b in 0..buckets {
        let s = boundary(b);
        let e = boundary(b + 1);
        if s >= e {
            continue;
        }
        let Some(first) = (s..e).find(|&i| y[i].is_finite() && x[i].is_finite()) else {
            xs.push(x[s]);
            ys.push(f64::NAN);
            continue;
        };
        let (mut imin, mut imax) = (first, first);
        for i in first..e {
            if !y[i].is_finite() || !x[i].is_finite() {
                continue;
            }
            if y[i] < y[imin] {
                imin = i;
            }
            if y[i] > y[imax] {
                imax = i;
            }
        }
        let (a, b2) = if imin <= imax { (imin, imax) } else { (imax, imin) };
        // Preserve gaps around/between extrema instead of drawing a false bridge.
        if (s..a).any(|i| !y[i].is_finite() || !x[i].is_finite()) {
            xs.push(x[s]);
            ys.push(f64::NAN);
        }
        xs.push(x[a]);
        ys.push(y[a]);
        if b2 != a {
            if (a + 1..b2).any(|i| !y[i].is_finite() || !x[i].is_finite()) {
                xs.push(x[b2]);
                ys.push(f64::NAN);
            }
            xs.push(x[b2]);
            ys.push(y[b2]);
        }
        if (b2 + 1..e).any(|i| !y[i].is_finite() || !x[i].is_finite()) {
            xs.push(x[e - 1]);
            ys.push(f64::NAN);
        }
    }
    (xs, ys)
}

/// Lineare Interpolation in einer aufsteigend sortierten Stützstellenfolge.
pub fn interp(xq: f64, xs: &[f64], ys: &[f64]) -> f64 {
    interp_with_breaks(xq, xs, ys, &[])
}

/// Ein gesetztes `breaks[j]` trennt die Stützstellen j−1 und j.
pub(crate) fn interp_with_breaks(xq: f64, xs: &[f64], ys: &[f64], breaks: &[bool]) -> f64 {
    if xs.is_empty() || xs.len() != ys.len() || xq.is_nan() {
        return f64::NAN;
    }
    if xq <= xs[0] {
        return ys[0];
    }
    if xq >= xs[xs.len() - 1] {
        return ys[ys.len() - 1];
    }
    let j = xs.partition_point(|&v| v <= xq);
    if j == 0 || j == xs.len() {
        return f64::NAN;
    }
    let (x0, x1, y0, y1) = (xs[j - 1], xs[j], ys[j - 1], ys[j]);
    if xq == x0 {
        return y0;
    }
    if breaks.get(j) == Some(&true) {
        return f64::NAN;
    }
    if x1 > x0 { y0 + (y1 - y0) * (xq - x0) / (x1 - x0) } else { y0 }
}

#[cfg(test)]
mod display_tests {
    use super::*;

    #[test]
    fn decimation_preserves_a_peak_at_the_last_sample() {
        let x: Vec<_> = (0..4004).map(f64::from).collect();
        let mut y = vec![0.0; x.len()];
        y[4003] = 15.0;
        let (xs, ys) = decimate_minmax(&x, &y, 4000);
        assert_eq!(xs.last(), Some(&4003.0));
        assert_eq!(ys.last(), Some(&15.0));
    }

    #[test]
    fn interpolation_rejects_missing_coordinates() {
        assert!(interp(f64::NAN, &[1.0, 2.0], &[3.0, 4.0]).is_nan());
        assert!(interp(1.0, &[1.0, 2.0], &[]).is_nan());
        assert_eq!(interp(2.0, &[1.0, 2.0, 3.0], &[3.0, 4.0, f64::NAN]), 4.0);
    }

    #[test]
    fn first_missing_sample_does_not_hide_single_sample_current_spike() {
        let x: Vec<_> = (0..10).map(|i| i as f64).collect();
        let (xs, ys) = decimate_minmax(&x, &[f64::NAN, 0.0, 100.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], 4);
        assert_eq!(xs.len(), ys.len());
        assert!(ys.contains(&100.0));
        assert!(ys.iter().any(|v| v.is_nan()));
    }
}
