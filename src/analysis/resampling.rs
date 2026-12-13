//! Explicit, gap-aware conversion to an evenly spaced time grid.

use std::{borrow::Cow, collections::BTreeSet, ops::Range};

use anyhow::{Context, Result, ensure};

use crate::{
    data::{Channel, Derivation, DerivationOperation, Segment, XAxis, trigger_time_offset},
    dsp::filter::lowpass,
};

const MAX_TARGET_SAMPLES: usize = 10_000_000;
const FILTER_ORDER: usize = 6;
const FILTER_PADDING: usize = 3 * (FILTER_ORDER + 1);
const STEP_TOLERANCE: f64 = 1e-6;

pub struct Settings {
    /// Ignored when using a reference channel's time grid.
    pub rate_hz: f64,
    pub max_gap_s: Option<f64>,
}

pub struct Resampled {
    pub channel: Channel,
    pub missing_samples: usize,
    pub short_blocks: usize,
    pub antialias_cutoff_hz: Option<f64>,
    pub assumed_shared_clock: bool,
}

struct Grid {
    start: f64,
    step: f64,
    length: usize,
}

// Subtracting timestamps near a large origin (e.g. Unix seconds) loses
// precision. Snap only round-off-equivalent points before ceil/floor.
fn grid_position(time: f64, start: f64, step: f64) -> f64 {
    let position = (time - start) / step;
    let nearest = position.round();
    let rounding = time.abs().max(start.abs()) * f64::EPSILON * 4.0 / step;
    if start + nearest * step == time || (position - nearest).abs() <= (1e-8 + rounding).min(1e-3) {
        nearest
    } else {
        position
    }
}

impl Grid {
    fn time(&self, index: usize) -> f64 {
        self.start + index as f64 * self.step
    }

    fn indexes(&self, start: f64, end: f64) -> Range<usize> {
        let start = grid_position(start, self.start, self.step).ceil().max(0.0) as usize;
        let end = (grid_position(end, self.start, self.step).floor() as isize).saturating_add(1).max(0) as usize;
        start.min(self.length)..end.min(self.length)
    }
}

/// Create a derived channel. A reference, when provided, supplies only the
/// target clock and sample grid, not values. Gaps are never interpolated.
pub fn resample(source: &Channel, settings: Settings, reference: Option<&Channel>) -> Result<Resampled> {
    ensure!(
        settings.max_gap_s.is_none_or(|value| value.is_finite() && value > 0.0),
        tr!(
            "Der maximale Stützstellenabstand muss endlich und positiv sein",
            "The maximum gap must be finite and positive"
        )
    );
    let times = time_coordinates(source)?;
    let source_start = times[0];
    let source_end = times[times.len() - 1];

    let (step, origin, lower, upper, assumed_shared_clock) = if let Some(reference) = reference {
        let reference_times = time_coordinates(reference)?;
        let step = match reference.x {
            XAxis::Uniform { dx, .. } => dx,
            XAxis::Explicit(_) => uniform_step(&reference_times).context(tr!(
                "Der Referenzkanal braucht ein gleichmäßiges Zeitraster",
                "The reference channel requires a uniform time grid"
            ))?,
        };
        let clock_flags = (source.metadata.trigger_time.is_some(), reference.metadata.trigger_time.is_some());
        ensure!(
            clock_flags.0 == clock_flags.1,
            tr!(
                "Ein absoluter und ein unbekannter Zeitbezug lassen sich nicht ausrichten",
                "Cannot align one absolute clock with one unknown clock"
            )
        );
        let offset = trigger_time_offset(source, reference)?;
        let origin = reference_times[0] + offset;
        let end = reference_times[reference_times.len() - 1] + offset;
        (step, origin, source_start.max(origin), source_end.min(end), !clock_flags.0)
    } else {
        ensure!(
            settings.rate_hz.is_finite() && settings.rate_hz > 0.0,
            tr!("Die Zielrate muss endlich und positiv sein", "Enter a finite, positive target rate")
        );
        (settings.rate_hz.recip(), source_start, source_start, source_end, false)
    };
    ensure!(
        step.is_finite() && step > 0.0 && step.recip().is_finite() && origin.is_finite(),
        tr!("Ungültiges Ziel-Zeitraster", "Invalid target time grid")
    );
    let first = grid_position(lower, origin, step).ceil();
    let last = grid_position(upper, origin, step).floor();
    let length = last - first + 1.0;
    ensure!(
        length.is_finite() && length >= 2.0,
        tr!(
            "Weniger als zwei Zielwerte im überlappenden Zeitbereich",
            "Fewer than two target samples in the overlapping time span"
        )
    );
    ensure!(
        length <= MAX_TARGET_SAMPLES as f64,
        tr_fmt!(
            "Das Zielraster überschreitet {MAX_TARGET_SAMPLES} Werte; niedrigere Rate oder kürzere Aufzeichnung wählen",
            "Target grid exceeds {MAX_TARGET_SAMPLES} samples; choose a lower rate or smaller recording"
        )
    );
    let grid = Grid {
        start: origin + first * step,
        step,
        length: length as usize,
    };
    let last_time = grid.time(grid.length - 1);
    let largest_time = grid.start.abs().max(last_time.abs());
    ensure!(
        last_time.is_finite() && grid.step >= largest_time.next_up() - largest_time && grid.time(1) > grid.start && last_time > grid.time(grid.length - 2),
        tr!(
            "Das Zielintervall ist bei diesem Zeitursprung nicht darstellbar",
            "Target interval cannot be represented at this time origin"
        )
    );

    let mut values = vec![f64::NAN; grid.length];
    let mut segments: Vec<Segment> = Vec::new();
    let mut cutoff = None;
    let mut short_blocks = 0;

    for block in finite_blocks(source, &times, settings.max_gap_s)? {
        let x = &times[block.clone()];
        let y = &source.values[block];
        let first = x[0];
        let last = x[x.len() - 1];
        let mut target = grid.indexes(first, last);
        // A grid point can be round-off-equivalent to both sides of a
        // boundary. Never count that point in two segments.
        if let Some(previous) = segments.last() {
            target.start = target.start.max(previous.start + previous.len);
        }
        if target.is_empty() {
            continue;
        }

        // Use the recorded interval when available. Computing the shortest
        // interval from large absolute times can spuriously trigger filtering.
        let downsample = match source.x {
            XAxis::Uniform { dx, .. } if x.len() > 1 && step > dx * (1.0 + STEP_TOLERANCE) => Some(dx),
            XAxis::Explicit(_) if x.windows(2).any(|pair| step - (pair[1] - pair[0]) > interval_tolerance(pair, step)) => {
                Some(uniform_step(x).context(tr!(
                    "Ein ungleichmäßiger Eingangsblock kann nicht mit einem äquidistanten Anti-Aliasing-Filter heruntergetaktet werden",
                    "Cannot downsample a nonuniform input block with a uniform anti-aliasing filter"
                ))?)
            }
            _ => None,
        };
        let y = if let Some(input_step) = downsample {
            if y.len() <= FILTER_PADDING {
                short_blocks += 1;
                continue;
            }
            let fc = 0.4 / step;
            let filtered = lowpass(y, input_step.recip(), fc, FILTER_ORDER)?;
            ensure!(
                filtered.iter().all(|value| value.is_finite()),
                tr!(
                    "Das Anti-Aliasing-Filter lieferte nicht endliche Werte",
                    "Anti-aliasing filter returned non-finite values"
                )
            );
            cutoff = Some(fc);
            Cow::Owned(filtered)
        } else {
            Cow::Borrowed(y)
        };

        let mut right = 0;
        for index in target.clone() {
            // Include round-off-equivalent endpoint grid positions without extrapolation.
            let t = grid.time(index).clamp(first, last);
            while right + 1 < x.len() && x[right] < t {
                right += 1;
            }
            values[index] = if right == 0 || x[right] == t {
                y[right]
            } else {
                let fraction = (t - x[right - 1]) / (x[right] - x[right - 1]);
                y[right - 1] * (1.0 - fraction) + y[right] * fraction
            };
        }
        segments.push(Segment {
            start: target.start,
            len: target.len(),
            x0: grid.time(target.start),
            add_time: 0.0,
        });
    }
    let valid_samples = values.iter().filter(|value| value.is_finite()).count();
    ensure!(
        valid_samples >= 2,
        tr!(
            "Weniger als zwei gültige Ausgabewerte; Überlappung und Länge der Filterblöcke prüfen",
            "Less than two valid output samples; verify the overlap and filter block lengths"
        )
    );
    let missing_samples = values.len() - valid_samples;
    let mut metadata = source.metadata.for_derived_channel(false);
    metadata.segments = segments;
    let inputs = std::iter::once(source.name.clone())
        .chain(reference.map(|channel| channel.name.clone()))
        .collect();
    metadata.derivation = Some(Derivation::new(
        inputs,
        DerivationOperation::Resample {
            sample_rate_hz: grid.step.recip(),
            max_gap_s: settings.max_gap_s,
            antialias_cutoff_hz: cutoff,
            aligned_to_reference: reference.is_some(),
            assumed_shared_clock,
        },
    ));

    Ok(Resampled {
        channel: Channel {
            name: tr_fmt!("{} · neues Raster", "{} · resampled", source.name),
            comment: tr_fmt!("berechnet: neues Zeitraster aus „{}“", "calculated: new time grid from “{}”", source.name),
            unit: source.unit.clone(),
            values,
            x: XAxis::Uniform { dx: grid.step, x0: grid.start },
            x_is_time: true,
            x_unit: "s".into(),
            source_x_unit: "s".into(),
            metadata,
        },
        missing_samples,
        short_blocks,
        antialias_cutoff_hz: cutoff,
        assumed_shared_clock,
    })
}

fn time_coordinates(channel: &Channel) -> Result<Vec<f64>> {
    ensure!(
        channel.x_is_time && channel.len() >= 2,
        tr_fmt!(
            "Kanal '{}': mindestens zwei zeitbasierte Messwerte erforderlich",
            "Channel '{}': need at least two recorded time samples",
            channel.name
        )
    );
    let time = channel.x_values();
    ensure!(
        time.len() == channel.len() && time.iter().all(|value| value.is_finite()) && time.windows(2).all(|pair| pair[0] < pair[1]),
        tr_fmt!(
            "Kanal '{}': endliche, streng aufsteigende Zeitwerte erforderlich",
            "Channel '{}': need finite, strictly increasing time samples",
            channel.name
        )
    );
    Ok(time)
}

fn interval_tolerance(pair: &[f64], step: f64) -> f64 {
    step * STEP_TOLERANCE + pair[0].abs().max(pair[1].abs()) * f64::EPSILON * 4.0
}

fn uniform_step(x: &[f64]) -> Option<f64> {
    let first = x.first()?;
    let last = x.last()?;
    let step = (last - first) / (x.len() - 1) as f64;
    (step.is_finite() && step > 0.0 && x.windows(2).all(|pair| ((pair[1] - pair[0]) - step).abs() <= interval_tolerance(pair, step))).then_some(step)
}

fn finite_blocks(source: &Channel, times: &[f64], max_gap_s: Option<f64>) -> Result<Vec<Range<usize>>> {
    let mut cuts = BTreeSet::new();
    for segment in &source.metadata.segments {
        let invalid_segment = tr!("Ungültiger Quellsegmentbereich", "Invalid source segment range");
        let end = segment.start.checked_add(segment.len).context(invalid_segment)?;
        ensure!(segment.len > 0 && end <= source.len(), invalid_segment);
        cuts.extend([segment.start, end]);
    }
    let mut starts_at = None;
    let mut blocks = Vec::new();
    for (index, &value) in source.values.iter().enumerate() {
        let exceeds_limit = index > 0
            && max_gap_s.is_some_and(|limit| {
                let left = times[index - 1];
                let right = times[index];
                let tolerance = limit * 1e-9 + left.abs().max(right.abs()) * f64::EPSILON * 4.0;
                right - left > limit + tolerance
            });
        let discontinuity = cuts.contains(&index) || exceeds_limit;
        if (discontinuity || !value.is_finite())
            && let Some(start) = starts_at.take()
        {
            blocks.push(start..index);
        }
        if value.is_finite() {
            starts_at.get_or_insert(index);
        }
    }
    if let Some(start) = starts_at {
        blocks.push(start..source.len());
    }
    Ok(blocks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    #[test]
    fn resampling_rate_validation_is_localized() {
        let channel = test_channel(XAxis::Uniform { dx: 1.0, x0: 0.0 }, vec![1.0, 2.0]);
        let error = resample(
            &channel,
            Settings {
                rate_hz: -1.0,
                max_gap_s: None,
            },
            None,
        )
        .err()
        .unwrap();
        assert_eq!(
            error.to_string(),
            tr!("Die Zielrate muss endlich und positiv sein", "Enter a finite, positive target rate")
        );
    }

    fn test_channel(x: XAxis, values: Vec<f64>) -> Channel {
        Channel {
            name: "Original".into(),
            unit: "V".into(),
            comment: String::new(),
            values,
            x,
            x_is_time: true,
            x_unit: "s".into(),
            source_x_unit: "s".into(),
            metadata: Default::default(),
        }
    }

    #[test]
    fn aligns_to_recorded_reference_clock_without_filling_gaps() {
        let mut source = test_channel(XAxis::Uniform { dx: 1.0, x0: 0.0 }, vec![1.0, 3.0, f64::NAN, 4.0, 5.0]);
        source.metadata.trigger_time = Some("2025-01-01T00:00:00Z".into());
        let mut reference = test_channel(XAxis::Uniform { dx: 0.5, x0: 0.0 }, vec![0.0; 7]);
        reference.metadata.trigger_time = Some("2025-01-01T00:00:01Z".into());
        let result = resample(&source, Settings { rate_hz: 0.0, max_gap_s: None }, Some(&reference)).unwrap();
        assert_eq!(result.channel.x_at(0), 1.0);
        assert_eq!(result.channel.x_at(6), 4.0);
        assert_eq!(result.channel.values[0], 3.0);
        assert!(result.channel.values[1..4].iter().all(|value| value.is_nan()));
        assert_eq!(&result.channel.values[4..], &[4.0, 4.5, 5.0]);
        assert_eq!(result.channel.metadata.segments.len(), 2);
        assert!(super::super::Signal::from_channel(&result.channel, None).is_err());
        assert!(super::super::Signal::from_channel(&result.channel.extract_segment(1).unwrap(), None).is_ok());
    }

    #[test]
    fn equal_rate_at_large_time_origin_preserves_endpoints_and_gaps() {
        let x0 = 1_700_000_000.0;
        let dx = 0.001;
        let mut source = test_channel(XAxis::Uniform { dx, x0 }, vec![1.0, 2.0, f64::NAN, 4.0, 5.0]);
        for axis in [source.x.clone(), XAxis::Explicit(source.x_values())] {
            source.x = axis;
            let result = resample(
                &source,
                Settings {
                    rate_hz: 1000.0,
                    max_gap_s: None,
                },
                None,
            )
            .unwrap();
            assert_eq!(result.channel.len(), 5);
            assert_eq!(result.channel.x_at(4), x0 + 4.0 * dx);
            assert_eq!(&result.channel.values[..2], &[1.0, 2.0]);
            assert!(result.channel.values[2].is_nan());
            assert_eq!(&result.channel.values[3..], &[4.0, 5.0]);
            assert_eq!(result.channel.metadata.segments.len(), 2);
            assert_eq!(result.antialias_cutoff_hz, None);
            assert_eq!(result.short_blocks, 0);
        }
    }

    #[test]
    fn documented_boundaries_and_maximum_spacing_split_interpolation() {
        let mut source = test_channel(XAxis::Explicit(vec![0.0, 1.0, 2.0, 4.0, 5.0]), vec![1.0, 2.0, 3.0, 4.0, 5.0]);
        source.metadata.segments.push(Segment {
            start: 0,
            len: 2,
            x0: 0.0,
            add_time: 0.0,
        });
        let result = resample(
            &source,
            Settings {
                rate_hz: 2.0,
                max_gap_s: Some(1.0),
            },
            None,
        )
        .unwrap();
        for index in [3, 5, 6, 7] {
            assert!(result.channel.values[index].is_nan(), "index {index}");
        }
        assert_eq!(result.channel.values[4], 3.0);
        assert_eq!(result.channel.values[9], 4.5);
    }

    #[test]
    fn anti_aliasing_removes_out_of_band_tone_before_decimation() {
        let fs = 1000.0;
        let source = test_channel(
            XAxis::Uniform { dx: 1.0 / fs, x0: 0.0 },
            (0..4000)
                .map(|index| {
                    let t = index as f64 / fs;
                    (TAU * 5.0 * t).sin() + (TAU * 175.0 * t).sin()
                })
                .collect(),
        );
        let result = resample(
            &source,
            Settings {
                rate_hz: 100.0,
                max_gap_s: None,
            },
            None,
        )
        .unwrap();
        assert_eq!(result.antialias_cutoff_hz, Some(40.0));
        for index in 50..350 {
            let expected = (TAU * 5.0 * result.channel.x_at(index)).sin();
            assert!((result.channel.values[index] - expected).abs() < 0.003);
        }
    }

    #[test]
    fn refuses_downsampling_a_nonuniform_block_and_one_sided_trigger() {
        let mut source = test_channel(XAxis::Explicit(vec![0.0, 0.1, 0.3, 0.4, 0.6]), vec![1.0; 5]);
        assert!(resample(&source, Settings { rate_hz: 5.0, max_gap_s: None }, None).is_err());
        source.metadata.trigger_time = Some("2025-01-01T00:00:00Z".into());
        let reference = test_channel(XAxis::Uniform { dx: 0.1, x0: 0.0 }, vec![1.0; 7]);
        assert!(resample(&source, Settings { rate_hz: 5.0, max_gap_s: None }, Some(&reference)).is_err());
    }
}
