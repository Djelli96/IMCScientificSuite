//! Datenmodell: Kanäle mit physikalischen Werten, Einheit und Zeitachse in Sekunden.

pub mod metadata;
pub mod table;
pub mod units;
pub use metadata::*;

use serde::{Deserialize, Serialize};

use std::path::PathBuf;

pub use table::{RawTable, TableConfig};

/// Abszisse eines Kanals. Bei Zeitsignalen immer in **Sekunden**.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum XAxis {
    /// Äquidistant: `x[i] = x0 + i * dx`
    Uniform { dx: f64, x0: f64 },
    /// Explizite Stützstellen (z. B. aus einer Zeit-Spalte oder XY-Kanal)
    Explicit(#[serde(with = "metadata::samples")] Vec<f64>),
}

impl XAxis {
    /// Align decimal window endpoints to the computed clock, e.g. 0.3 to
    /// 3 * 0.1. Explicit coordinates are recorded values and stay exact.
    pub(crate) fn snap_window(&self, (start, end): (f64, f64)) -> (f64, f64) {
        let Self::Uniform { dx, x0 } = *self else {
            return (start, end);
        };
        if !(start.is_finite() && end.is_finite() && start <= end && dx.is_finite() && dx > 0.0 && x0.is_finite()) {
            return (start, end);
        }
        let snap = |time: f64| {
            let offset = ((time - x0) / dx).round() * dx;
            let sample = x0 + offset;
            // Include the operands in the error bound for cancellation near
            // zero. Never expand a window by an adjacent sample interval.
            let scale = time.abs().max(x0.abs()).max(offset.abs());
            let tolerance = (4.0 * f64::EPSILON * scale).min(dx * 0.25);
            if (sample - time).abs() <= tolerance { sample } else { time }
        };
        (snap(start), snap(end))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Channel {
    pub name: String,
    /// Einheit der Messwerte (z. B. `V`, `mV`, `m/s²`)
    pub unit: String,
    pub comment: String,
    /// Physikalische Messwerte (bereits mit Faktor/Offset skaliert)
    #[serde(with = "metadata::samples")]
    pub values: Vec<f64>,
    pub x: XAxis,
    /// `true`, wenn die Abszisse eine Zeit ist (dann in Sekunden). Bei Spektren z. B. Hz.
    pub x_is_time: bool,
    /// Einheit der Abszisse nach Normierung (`s` bei Zeitsignalen)
    pub x_unit: String,
    /// Einheit der Abszisse so, wie sie in der Quelldatei stand (z. B. `ms`)
    pub source_x_unit: String,
    #[serde(default)]
    pub metadata: ChannelMetadata,
}

impl Channel {
    /// Old files may only contain a localized provenance prefix.
    #[cfg(feature = "gui")]
    pub(crate) fn is_derived(&self) -> bool {
        self.metadata.derivation.is_some()
            || ["berechnet:", "gefiltert:", "calculated:", "filtered:"]
                .iter()
                .any(|prefix| self.comment.starts_with(prefix))
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Abtastintervall in Abszisseneinheit (Sekunden bei Zeitsignalen).
    pub fn dx(&self) -> Option<f64> {
        match &self.x {
            XAxis::Uniform { dx, .. } => (dx.is_finite() && *dx > 0.0).then_some(*dx),
            XAxis::Explicit(x) => median_step(x),
        }
    }

    /// Abtastrate in Hz – nur für Zeitsignale.
    pub fn sample_rate(&self) -> Option<f64> {
        if !self.x_is_time {
            return None;
        }
        self.dx().map(|dx| 1.0 / dx)
    }

    /// Abweichung der Abtastschritte vom Median (relativ). 0 bei äquidistanten Daten.
    pub fn sampling_irregularity(&self) -> f64 {
        match &self.x {
            XAxis::Uniform { .. } => 0.0,
            XAxis::Explicit(x) => {
                let Some(med) = median_step(x) else { return 0.0 };
                x.windows(2).map(|w| ((w[1] - w[0]) - med).abs() / med).fold(0.0, f64::max)
            }
        }
    }

    pub fn x_at(&self, i: usize) -> f64 {
        match &self.x {
            XAxis::Uniform { dx, x0 } => x0 + i as f64 * dx,
            XAxis::Explicit(x) => x.get(i).copied().unwrap_or(f64::NAN),
        }
    }

    pub fn x_values(&self) -> Vec<f64> {
        match &self.x {
            XAxis::Uniform { dx, x0 } => (0..self.values.len()).map(|i| x0 + i as f64 * dx).collect(),
            XAxis::Explicit(x) => x.clone(),
        }
    }

    pub fn duration(&self) -> f64 {
        if self.values.len() < 2 {
            return 0.0;
        }
        self.x_at(self.values.len() - 1) - self.x_at(0)
    }

    /// Extract one acquisition segment without closing gaps or changing absolute sample times.
    pub fn extract_segment(&self, index: usize) -> anyhow::Result<Self> {
        let segment = self.metadata.segments.get(index).ok_or_else(|| anyhow::anyhow!("Unknown segment {index}"))?;
        let end = segment
            .start
            .checked_add(segment.len)
            .filter(|&n| n <= self.len())
            .ok_or_else(|| anyhow::anyhow!("Invalid segment sample range"))?;
        anyhow::ensure!(segment.len > 0, "Empty acquisition segment");
        let mut result = self.clone();
        result.name = format!("{} / Segment {}", self.name, index + 1);
        result.comment = tr_fmt!("berechnet: Segment {} aus {}", "calculated: segment {} from {}", index + 1, self.name);
        result.metadata.derivation = Some(Derivation::new(
            vec![self.name.clone()],
            DerivationOperation::Segment {
                index,
                first_sample: segment.start,
                samples: segment.len,
            },
        ));
        result.values = self.values[segment.start..end].to_vec();
        result.x = match &self.x {
            XAxis::Uniform { dx, .. } => XAxis::Uniform {
                dx: *dx,
                x0: self.x_at(segment.start),
            },
            XAxis::Explicit(x) => {
                anyhow::ensure!(x.len() == self.len(), "X/Y lengths differ");
                let xs = x[segment.start..end].to_vec();
                if xs.len() > 1 && xs.windows(2).all(|p| ((p[1] - p[0]) - (xs[1] - xs[0])).abs() < 1e-8 * (xs[1] - xs[0]).abs()) {
                    XAxis::Uniform { dx: xs[1] - xs[0], x0: xs[0] }
                } else {
                    XAxis::Explicit(xs)
                }
            }
        };
        if let Some(c) = &mut result.metadata.complex {
            anyhow::ensure!(c.values.len() == self.len(), "Complex component lengths differ");
            c.values = c.values[segment.start..end].to_vec();
        }
        if let Some(exact) = &mut result.metadata.exact_integers {
            match exact {
                ExactIntegers::Signed(v) => {
                    anyhow::ensure!(v.len() == self.len(), "Raw integer lengths differ");
                    *v = v[segment.start..end].to_vec();
                }
                ExactIntegers::Unsigned(v) => {
                    anyhow::ensure!(v.len() == self.len(), "Raw integer lengths differ");
                    *v = v[segment.start..end].to_vec();
                }
            }
        }
        // Keep the original common trigger, with the selected relative time offset.
        result
            .metadata
            .properties
            .insert("segment.original_add_time".into(), segment.add_time.to_string());
        result.metadata.segments = vec![Segment {
            start: 0,
            len: segment.len,
            x0: self.x_at(segment.start),
            add_time: 0.0,
        }];
        Ok(result)
    }

    /// Anzeigename mit Einheit, z. B. `xl [V]`
    pub fn label(&self) -> String {
        let suffix = self.name.trim_end().strip_suffix(']').and_then(|name| name.rsplit_once('['));
        if self.unit.is_empty() || suffix.is_some_and(|(_, unit)| unit.trim() == self.unit) {
            self.name.clone()
        } else {
            format!("{} [{}]", self.name, self.unit)
        }
    }
}

/// Ein geladener Datensatz (eine Datei).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Dataset {
    pub source: PathBuf,
    /// z. B. `IMC RAW`, `CSV`, `Excel`
    pub format: String,
    pub channels: Vec<Channel>,
    /// Hinweise beim Import (Warnungen, Umrechnungen) – werden in der GUI angezeigt.
    pub notes: Vec<String>,
    pub trigger_time: Option<String>,
    #[serde(default)]
    pub metadata: DatasetMetadata,
}

impl Dataset {
    pub(crate) fn warn_import(&mut self, warning: String) {
        self.notes.push(warning.clone());
        self.metadata.import_warnings.push(warning);
    }

    pub fn channel_names(&self) -> Vec<String> {
        self.channels.iter().map(|c| c.name.clone()).collect()
    }

    pub fn find(&self, name: &str) -> Option<&Channel> {
        self.channels.iter().find(|c| c.name == name)
    }

    /// Kanal-Suche ohne Beachtung von Groß-/Kleinschreibung und Leerzeichen.
    pub fn find_loose(&self, name: &str) -> Option<&Channel> {
        let key = name.trim().to_lowercase();
        self.channels.iter().find(|c| c.name.trim().to_lowercase() == key)
    }
}

/// Median der Schrittweiten einer Stützstellenfolge.
pub fn median_step(x: &[f64]) -> Option<f64> {
    if x.len() < 2 {
        return None;
    }
    let mut d: Vec<f64> = x.windows(2).map(|w| w[1] - w[0]).filter(|v| v.is_finite()).collect();
    if d.is_empty() {
        return None;
    }
    d.sort_by(|a, b| a.total_cmp(b));
    let m = d[d.len() / 2];
    (m > 0.0).then_some(m)
}

/// Offset of B's relative clock in A's clock, from the independently recorded UTC triggers.
pub(crate) fn trigger_time_offset(a: &Channel, b: &Channel) -> anyhow::Result<f64> {
    match (&a.metadata.trigger_time, &b.metadata.trigger_time) {
        (Some(a), Some(b)) => {
            let a = chrono::DateTime::parse_from_rfc3339(a)?;
            let b = chrono::DateTime::parse_from_rfc3339(b)?;
            let duration = b.signed_duration_since(a);
            Ok(duration
                .num_nanoseconds()
                .map(|n| n as f64 * 1e-9)
                .unwrap_or_else(|| duration.num_milliseconds() as f64 * 1e-3))
        }
        _ => Ok(0.0),
    }
}

/// Bringt zwei Kanäle auf das gemeinsame äquidistante Zeitraster über den überlappenden Zeitbereich.
///
/// Bei unterschiedlichen Abtastraten gilt das feinere Raster; den schnellen Kanal auf das
/// gröbere auszudünnen, würde seine hohen Frequenzen als falsche tiefe zurückfalten.
/// Aufnahmelücken im gemeinsamen Zeitbereich werden abgelehnt statt überbrückt.
///
/// Rückgabe: `(werte_a, werte_b, abtastrate)`.
pub fn align_pair(a: &Channel, b: &Channel) -> anyhow::Result<(Vec<f64>, Vec<f64>, f64)> {
    let (a, b, fs, _) = align_pair_with_time(a, b)?;
    Ok((a, b, fs))
}

/// Wie [`align_pair`], zusätzlich mit dem Zeitpunkt der ersten gemeinsamen Stützstelle.
pub(crate) fn align_pair_with_time(a: &Channel, b: &Channel) -> anyhow::Result<(Vec<f64>, Vec<f64>, f64, f64)> {
    let b_offset = trigger_time_offset(a, b)?;
    let overlap_error = || {
        anyhow::anyhow!(tr_fmt!(
            "Kanäle '{}' und '{}' überlappen sich nicht ausreichend",
            "Channels '{}' and '{}' do not overlap sufficiently",
            a.name,
            b.name
        ))
    };
    // Schneller Pfad: identisches äquidistantes Raster
    if let (XAxis::Uniform { dx: da, x0: xa }, XAxis::Uniform { dx: db, x0: xb }) = (&a.x, &b.x)
        && da.is_finite()
        && da.recip().is_finite()
        && *da > 0.0
        && ((da - db) / da).abs() < 1e-9
    {
        let shift = (xb + b_offset - xa) / da;
        if (shift - shift.round()).abs() < 1e-6 {
            let shift = shift.round() as i64;
            let (sa, sb) = if shift >= 0 {
                (shift as usize, 0usize)
            } else {
                (0usize, shift.unsigned_abs() as usize)
            };
            let n = a.len().saturating_sub(sa).min(b.len().saturating_sub(sb));
            if n < 2 {
                return Err(overlap_error());
            }
            let (va, vb) = (&a.values[sa..sa + n], &b.values[sb..sb + n]);
            if va.iter().chain(vb).all(|v| v.is_finite()) {
                return Ok((va.to_vec(), vb.to_vec(), da.recip(), a.x_at(sa)));
            }
        }
    }

    let points_a = interpolation_points(a)?;
    let points_b = interpolation_points(b)?.into_iter().map(|(t, v)| (t + b_offset, v)).collect::<Vec<_>>();
    let overlap_start = points_a[0].0.max(points_b[0].0);
    let overlap_end = points_a.last().unwrap().0.min(points_b.last().unwrap().0);
    if overlap_start >= overlap_end {
        return Err(overlap_error());
    }

    ensure_no_gap(a, 0.0, overlap_start, overlap_end)?;
    ensure_no_gap(b, b_offset, overlap_start, overlap_end)?;

    let step = |ch: &Channel| match ch.x {
        XAxis::Uniform { dx, .. } => dx,
        // Gleiche Dauer und Stichprobenzahl wie die ursprüngliche unregelmäßige Achse.
        XAxis::Explicit(_) => ch.duration() / (ch.len() - 1) as f64,
    };
    let (step_a, step_b) = (step(a), step(b));
    let (origin, dx, grid_len) = if step_b < step_a * 0.999 {
        (b.x_at(0) + b_offset, step_b, b.len())
    } else {
        (a.x_at(0), step_a, a.len())
    };
    anyhow::ensure!(
        dx.is_finite() && dx > 0.0 && dx.recip().is_finite(),
        "{}",
        tr_fmt!("Kanal '{}' hat keine gültige Abtastung", "Channel '{}' has no valid sample rate", a.name)
    );
    let start = (((overlap_start - origin) / dx) - 1e-6).ceil() as usize;
    let end = ((((overlap_end - origin) / dx) + 1e-6).floor() as usize).min(grid_len - 1);
    if start >= end {
        return Err(overlap_error());
    }

    let mut va = Vec::with_capacity(end - start + 1);
    let mut vb = Vec::with_capacity(end - start + 1);
    let (mut ia, mut ib) = (0, 0);
    for i in start..=end {
        let t = origin + i as f64 * dx;
        va.push(interpolate_at(&points_a, &mut ia, t));
        vb.push(interpolate_at(&points_b, &mut ib, t));
    }
    Ok((va, vb, dx.recip(), origin + start as f64 * dx))
}

/// Lehnt dokumentierte Aufnahmepausen und große undokumentierte Zeitsprünge ab, die in
/// `[start, end]` (Uhr des ersten Kanals) liegen. Einzelne Fehlwerte und leicht
/// unregelmäßige Zeitachsen dürfen weiterhin interpoliert werden.
fn ensure_no_gap(channel: &Channel, offset: f64, start: f64, end: f64) -> anyhow::Result<()> {
    const DOCUMENTED: f64 = 1.5;
    const UNDOCUMENTED: f64 = 5.0;
    let Some(step) = channel.dx() else { return Ok(()) };
    let mut boundary = vec![false; channel.len()];
    for segment in &channel.metadata.segments {
        for index in [segment.start, segment.start.saturating_add(segment.len)] {
            if let Some(flag) = boundary.get_mut(index) {
                *flag = true;
            }
        }
    }
    // Ein neu abgetasteter Kanal hat ein lückenloses Raster mit Fehlwerten zwischen den
    // Blöcken: Der Abstand zählt deshalb ab dem letzten gültigen Wert.
    let mut last_valid = None;
    let mut crossed = false;
    for i in 0..channel.len() {
        crossed |= boundary[i];
        let t = channel.x_at(i) + offset;
        let jump = i > 0 && t - (channel.x_at(i - 1) + offset) > UNDOCUMENTED * step;
        if !channel.values[i].is_finite() {
            if jump {
                crossed = true;
            }
            continue;
        }
        if let Some(previous) = last_valid
            && previous < end
            && t > start
            && (jump || (crossed && t - previous > DOCUMENTED * step))
        {
            anyhow::bail!(tr_fmt!(
                "Kanal '{}': Aufnahmelücke von {} s im gemeinsamen Zeitbereich. Bitte zuerst die Aufnahmesegmente aufteilen und einzeln auswerten.",
                "Channel '{}': acquisition gap of {} s in the common time span. Split the acquisition segments first and analyze them individually.",
                channel.name,
                crate::report::fmt_num(t - previous)
            ));
        }
        last_valid = Some(t);
        crossed = false;
    }
    Ok(())
}

fn interpolation_points(channel: &Channel) -> anyhow::Result<Vec<(f64, f64)>> {
    if let XAxis::Explicit(x) = &channel.x {
        anyhow::ensure!(
            x.len() == channel.len(),
            "{}",
            tr_fmt!(
                "Kanal '{}': Anzahl Stützstellen und Werte stimmt nicht überein",
                "Channel '{}': number of X coordinates does not match the data",
                channel.name
            )
        );
    }
    let mut points = Vec::new();
    let mut previous = f64::NEG_INFINITY;
    for (i, &v) in channel.values.iter().enumerate() {
        let t = channel.x_at(i);
        anyhow::ensure!(
            t.is_finite() && t > previous,
            "{}",
            tr_fmt!(
                "Kanal '{}': Zeitachse muss endlich und streng steigend sein",
                "Channel '{}': time values must be finite and strictly increasing",
                channel.name
            )
        );
        previous = t;
        if v.is_finite() {
            points.push((t, v));
        }
    }
    anyhow::ensure!(
        points.len() >= 2,
        "{}",
        tr_fmt!(
            "Kanal '{}' enthält zu wenige gültige Werte",
            "Channel '{}' contains too few valid samples",
            channel.name
        )
    );
    Ok(points)
}

fn interpolate_at(points: &[(f64, f64)], index: &mut usize, t: f64) -> f64 {
    while *index + 2 < points.len() && points[*index + 1].0 < t {
        *index += 1;
    }
    let ((t0, a), (t1, b)) = (points[*index], points[*index + 1]);
    // Der Faktor kann wegen der Rastertoleranz an den Rändern knapp außerhalb liegen.
    let w = ((t - t0) / (t1 - t0)).clamp(0.0, 1.0);
    a * (1.0 - w) + b * w
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(name: &str, values: Vec<f64>, dx: f64, x0: f64) -> Channel {
        Channel {
            name: name.into(),
            unit: "V".into(),
            comment: String::new(),
            values,
            x: XAxis::Uniform { dx, x0 },
            x_is_time: true,
            x_unit: "s".into(),
            source_x_unit: "s".into(),
            metadata: Default::default(),
        }
    }

    #[test]
    fn labels_do_not_repeat_units_already_in_the_header() {
        let mut channel = ch("Voltage [V]", vec![], 1.0, 0.0);
        assert_eq!(channel.label(), "Voltage [V]");
        channel.name = "Voltage [L1]".into();
        assert_eq!(channel.label(), "Voltage [L1] [V]");
    }

    #[test]
    fn window_only_snaps_roundoff_on_a_uniform_clock() {
        let axis = XAxis::Uniform { dx: 0.1, x0: -0.3 };
        assert_eq!(axis.snap_window((0.0, 0.3)), (-0.3 + 3.0 * 0.1, -0.3 + 6.0 * 0.1));
        assert_eq!(axis.snap_window((0.0, 0.2999999999)).1, 0.2999999999);
        let axis = XAxis::Uniform { dx: 0.25, x0: 1e15 };
        assert_eq!(axis.snap_window((1e15, 1e15)), (1e15, 1e15));
        let explicit = XAxis::Explicit(vec![0.3, 0.3_f64.next_up()]);
        assert_eq!(explicit.snap_window((0.3, 0.3)), (0.3, 0.3));
    }

    #[test]
    fn align_shifted_uniform() {
        let a = ch("a", (0..10).map(|i| i as f64).collect(), 0.1, 0.0);
        let b = ch("b", (0..10).map(|i| i as f64 * 10.0).collect(), 0.1, 0.3);
        let (va, vb, fs) = align_pair(&a, &b).unwrap();
        assert_eq!(va.len(), 7);
        assert_eq!(va[0], 3.0);
        assert_eq!(vb[0], 0.0);
        assert!((fs - 10.0).abs() < 1e-9);
    }

    #[test]
    fn align_distinct_utc_triggers_instead_of_relative_clock_zero() {
        let mut a = ch("a", (0..10).map(|i| i as f64).collect(), 0.1, 0.0);
        let mut b = ch("b", (0..10).map(|i| i as f64 * 10.0).collect(), 0.1, 0.0);
        a.metadata.trigger_time = Some("2026-12-07T10:00:00Z".into());
        b.metadata.trigger_time = Some("2026-12-07T10:00:00.300Z".into());
        let (va, vb, fs, t0) = align_pair_with_time(&a, &b).unwrap();
        assert_eq!(va[0], 3.0);
        assert_eq!(vb[0], 0.0);
        assert_eq!(va.len(), 7);
        assert!((t0 - 0.3).abs() < 1e-12);
        assert_eq!(fs, 10.0);
    }

    #[test]
    fn extract_segment_keeps_actual_clock_and_raw_samples() {
        let mut a = ch("a", vec![1.0, 2.0, 3.0, 4.0], 1.0, 0.0);
        a.x = XAxis::Explicit(vec![0.0, 1.0, 100.0, 101.0]);
        a.metadata.trigger_time = Some("2026-12-07T10:00:00Z".into());
        a.metadata.segments = vec![
            Segment {
                start: 0,
                len: 2,
                x0: 0.0,
                add_time: 0.0,
            },
            Segment {
                start: 2,
                len: 2,
                x0: 0.0,
                add_time: 100.0,
            },
        ];
        a.metadata.exact_integers = Some(ExactIntegers::Signed(vec![1, 2, 3, 4]));
        let b = a.extract_segment(1).unwrap();
        assert_eq!(b.values, vec![3.0, 4.0]);
        assert_eq!(b.x_at(0), 100.0);
        assert_eq!(b.x_at(1), 101.0);
        assert_eq!(b.metadata.trigger_time, a.metadata.trigger_time);
        assert_eq!(b.metadata.exact_integers, Some(ExactIntegers::Signed(vec![3, 4])));
    }

    #[test]
    fn align_resample() {
        let a = ch("a", vec![0.0; 11], 0.1, 0.0);
        let b = ch("b", (0..6).map(|i| i as f64).collect(), 0.2, 0.0);
        let (_va, vb, _) = align_pair(&a, &b).unwrap();
        assert_eq!(vb.len(), 11);
        assert!((vb[1] - 0.5).abs() < 1e-12);
    }

    #[test]
    fn align_returns_first_actual_grid_point_and_interpolates_gaps() {
        let a = ch("a", vec![0.0, 1.0, f64::NAN, 3.0, 4.0], 1.0, 0.0);
        let b = ch("b", vec![10.0, 12.0, 14.0, 16.0], 1.0, 0.5);
        let (va, vb, fs, t0) = align_pair_with_time(&a, &b).unwrap();
        assert_eq!(va, [1.0, 2.0, 3.0]);
        assert_eq!(vb, [11.0, 13.0, 15.0]);
        assert_eq!(t0, 1.0);
        assert_eq!(fs, 1.0);
    }

    #[test]
    fn irregular_reference_is_interpolated_on_a_uniform_grid() {
        let mut a = ch("a", vec![0.0, 1.5, 2.5, 3.0], 1.0, 0.0);
        a.x = XAxis::Explicit(a.values.clone());
        let b = ch("b", vec![0.0, 1.0, 2.0, 3.0], 1.0, 0.0);
        let (va, vb, fs) = align_pair(&a, &b).unwrap();
        assert_eq!(va, [0.0, 1.0, 2.0, 3.0]);
        assert_eq!(va, vb);
        assert_eq!(fs, 1.0);
    }
}
