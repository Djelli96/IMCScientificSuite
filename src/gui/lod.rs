//! Min/Max-Pyramide für lange Kurven: Ausschnitte lassen sich aus den Originalwerten
//! zeichnen, ohne je Bild alle Messwerte zu durchlaufen.

use std::ops::Range;

const BASE: usize = 16;
const FACTOR: usize = 4;
/// Blöcke außerhalb des sichtbaren Ausschnitts (nur für Gesamtgrenzen und Verschieben).
const OVERVIEW_BLOCKS: usize = 1000;

const EMPTY: u32 = u32::MAX;
const BEFORE: u8 = 1;
const BETWEEN: u8 = 2;
const AFTER: u8 = 4;

/// Erstes Minimum und Maximum eines Blocks (relativ zum Blockanfang) und ob vor,
/// zwischen oder nach diesen beiden Werten Messwerte fehlen.
#[derive(Clone, Copy)]
struct Bucket {
    min: u32,
    max: u32,
    gaps: u8,
}

/// Lage der Extremwerte eines Blocks mit absoluten Indizes.
struct Span {
    start: usize,
    end: usize,
    extremes: Option<(usize, usize)>,
    gaps: u8,
}

impl Span {
    /// Teilstücke zwischen Blockrand und Extremwerten, jeweils mit Lückenkennung.
    fn parts(&self) -> [(usize, usize, bool); 3] {
        match self.extremes {
            None => [(self.start, self.end, true), (self.end, self.end, false), (self.end, self.end, false)],
            Some((min, max)) => {
                let (first, second) = (min.min(max), min.max(max));
                [
                    (self.start, first, self.gaps & BEFORE != 0),
                    (first, second, self.gaps & BETWEEN != 0),
                    (second, self.end, self.gaps & AFTER != 0),
                ]
            }
        }
    }
}

#[derive(Default)]
pub struct Pyramid {
    len: usize,
    levels: Vec<Vec<Bucket>>,
}

fn level_size(level: usize) -> usize {
    BASE * FACTOR.pow(level as u32)
}

fn merge(y: &[f64], start: usize, end: usize, children: &[Span]) -> Bucket {
    let mut extremes: Option<(usize, usize)> = None;
    for (min, max) in children.iter().filter_map(|child| child.extremes) {
        extremes = Some(match extremes {
            None => (min, max),
            Some((a, b)) => (if y[min] < y[a] { min } else { a }, if y[max] > y[b] { max } else { b }),
        });
    }
    let Some((min, max)) = extremes else {
        return Bucket {
            min: EMPTY,
            max: EMPTY,
            gaps: BEFORE,
        };
    };
    let (first, second) = (min.min(max), min.max(max));
    let gap = |from: usize, to: usize| {
        children
            .iter()
            .flat_map(Span::parts)
            .any(|(part_start, part_end, missing)| missing && part_start >= from && part_end <= to)
    };
    let mut gaps = 0;
    for (flag, from, to) in [(BEFORE, start, first), (BETWEEN, first, second), (AFTER, second, end)] {
        if from < to && gap(from, to) {
            gaps |= flag;
        }
    }
    Bucket {
        min: (min - start) as u32,
        max: (max - start) as u32,
        gaps,
    }
}

impl Pyramid {
    pub fn new(y: &[f64]) -> Self {
        let mut pyramid = Self { len: y.len(), levels: vec![] };
        if y.len() <= BASE {
            return pyramid;
        }
        let base = y
            .chunks(BASE)
            .enumerate()
            .map(|(k, chunk)| {
                let start = k * BASE;
                let children: Vec<_> = chunk
                    .iter()
                    .enumerate()
                    .map(|(i, v)| Span {
                        start: start + i,
                        end: start + i + 1,
                        extremes: v.is_finite().then_some((start + i, start + i)),
                        gaps: 0,
                    })
                    .collect();
                merge(y, start, start + chunk.len(), &children)
            })
            .collect();
        pyramid.levels.push(base);
        while pyramid.levels.last().is_some_and(|level| level.len() > FACTOR) && level_size(pyramid.levels.len()) < EMPTY as usize {
            let below = pyramid.levels.len() - 1;
            let size = level_size(below + 1);
            let next = (0..pyramid.levels[below].len().div_ceil(FACTOR))
                .map(|k| {
                    let children: Vec<_> = (k * FACTOR..((k + 1) * FACTOR).min(pyramid.levels[below].len()))
                        .map(|child| pyramid.span(below, child))
                        .collect();
                    merge(y, k * size, ((k + 1) * size).min(y.len()), &children)
                })
                .collect();
            pyramid.levels.push(next);
        }
        pyramid
    }

    fn span(&self, level: usize, index: usize) -> Span {
        let (bucket, size) = (self.levels[level][index], level_size(level));
        let start = index * size;
        Span {
            start,
            end: (start + size).min(self.len),
            extremes: (bucket.min != EMPTY).then_some((start + bucket.min as usize, start + bucket.max as usize)),
            gaps: bucket.gaps,
        }
    }

    /// Zerlegt `range` in möglichst große ganze Blöcke; `None` steht für einen Einzelwert.
    fn blocks(&self, range: Range<usize>, max_level: Option<usize>, mut visit: impl FnMut(usize, Option<Span>)) {
        let levels = max_level.map_or(0, |level| (level + 1).min(self.levels.len()));
        let mut position = range.start;
        while position < range.end {
            let level = (0..levels)
                .take_while(|&level| position.is_multiple_of(level_size(level)) && (position + level_size(level)).min(self.len) <= range.end)
                .last();
            match level {
                Some(level) => {
                    let span = self.span(level, position / level_size(level));
                    let end = span.end;
                    visit(position, Some(span));
                    position = end;
                }
                None => {
                    visit(position, None);
                    position += 1;
                }
            }
        }
    }

    /// Indizes des ersten kleinsten und ersten größten gültigen Werts im Bereich.
    pub fn extremes(&self, y: &[f64], range: Range<usize>) -> Option<(usize, usize)> {
        let mut result: Option<(usize, usize)> = None;
        self.blocks(range, self.levels.len().checked_sub(1), |position, span| {
            let found = match span {
                Some(span) => span.extremes,
                None => y[position].is_finite().then_some((position, position)),
            };
            if let Some((min, max)) = found {
                result = Some(match result {
                    None => (min, max),
                    Some((a, b)) => (if y[min] < y[a] { min } else { a }, if y[max] > y[b] { max } else { b }),
                });
            }
        });
        result
    }

    /// Nächster gültiger Wert ab `index` (einschließlich).
    pub fn next_finite(&self, y: &[f64], mut index: usize) -> Option<usize> {
        while index < self.len {
            if y[index].is_finite() {
                return Some(index);
            }
            index += (0..self.levels.len())
                .take_while(|&level| index.is_multiple_of(level_size(level)) && self.levels[level][index / level_size(level)].min == EMPTY)
                .last()
                .map_or(1, level_size);
        }
        None
    }

    /// Letzter gültiger Wert vor `end` (ausschließlich).
    pub fn previous_finite(&self, y: &[f64], mut end: usize) -> Option<usize> {
        while end > 0 {
            if y[end - 1].is_finite() {
                return Some(end - 1);
            }
            end -= (0..self.levels.len())
                .take_while(|&level| end.is_multiple_of(level_size(level)) && self.levels[level][end / level_size(level) - 1].min == EMPTY)
                .last()
                .map_or(1, level_size);
        }
        None
    }

    /// Ausschnitt auf Blockgrenzen erweitert; gleiche Ausschnitte ergeben gleiche Linienzüge.
    pub fn detail(&self, visible: Range<usize>, pixels: usize) -> Detail {
        let level = self.level_up_to(visible.len() / pixels.max(1));
        let size = level.map_or(1, level_size);
        Detail {
            start: visible.start / size * size,
            end: visible.end.next_multiple_of(size).min(self.len),
            level,
        }
    }

    fn level_up_to(&self, samples: usize) -> Option<usize> {
        (0..self.levels.len()).take_while(|&level| level_size(level) <= samples).last()
    }

    /// Stützstellen des Linienzugs in Messreihenfolge, `None` unterbricht die Linie an Lücken.
    /// Der Ausschnitt ist auf Bildpunktbreite genau, der Rest nur grob vertreten.
    pub fn outline(&self, y: &[f64], detail: Detail) -> Vec<Option<usize>> {
        let mut out: Vec<Option<usize>> = Vec::new();
        let overview = self.level_up_to(self.len / OVERVIEW_BLOCKS);
        let mut push = |position: usize, span: Option<Span>| {
            let mut add = |point: Option<usize>| {
                if point.is_some() || out.last().is_some_and(Option::is_some) {
                    out.push(point);
                }
            };
            let Some(span) = span else {
                add(y[position].is_finite().then_some(position));
                return;
            };
            let Some((min, max)) = span.extremes else {
                add(None);
                return;
            };
            if span.gaps & BEFORE != 0 {
                add(None);
            }
            add(Some(min.min(max)));
            if min != max {
                if span.gaps & BETWEEN != 0 {
                    add(None);
                }
                add(Some(min.max(max)));
            }
            if span.gaps & AFTER != 0 {
                add(None);
            }
        };
        self.blocks(0..detail.start, overview, &mut push);
        self.blocks(detail.start..detail.end, detail.level, &mut push);
        self.blocks(detail.end..self.len, overview, &mut push);
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Detail {
    start: usize,
    end: usize,
    level: Option<usize>,
}

/// Indexbereich der aufsteigenden Abszisse, der `[low, high]` überdeckt (Binärsuche).
pub fn index_range(len: usize, x: impl Fn(usize) -> f64, low: f64, high: f64) -> Range<usize> {
    let start = partition(len, |i| x(i) < low);
    start..partition(len, |i| x(i) <= high).max(start)
}

pub fn partition(len: usize, before: impl Fn(usize) -> bool) -> usize {
    let (mut low, mut high) = (0, len);
    while low < high {
        let middle = low + (high - low) / 2;
        if before(middle) {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    low
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reproduzierbare Testwerte mit Lücken unterschiedlicher Länge.
    fn samples(len: usize) -> Vec<f64> {
        let mut state = 7u64;
        let mut y: Vec<f64> = (0..len)
            .map(|_| {
                state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                if state >> 58 == 0 { f64::NAN } else { ((state >> 33) % 1000) as f64 - 500.0 }
            })
            .collect();
        for range in [100..103, 900..1400, 2048..2112] {
            y.get_mut(range).into_iter().flatten().for_each(|v| *v = f64::NAN);
        }
        y
    }

    #[test]
    fn extremes_and_valid_neighbors_match_a_full_scan() {
        let y = samples(5003);
        let pyramid = Pyramid::new(&y);
        for (start, end) in [
            (0, 5003),
            (1, 5002),
            (17, 18),
            (95, 1401),
            (901, 1399),
            (2048, 2112),
            (3000, 4097),
            (4999, 5003),
        ] {
            let mut expected: Option<(usize, usize)> = None;
            for i in (start..end).filter(|&i| y[i].is_finite()) {
                let (a, b) = expected.unwrap_or((i, i));
                expected = Some((if y[i] < y[a] { i } else { a }, if y[i] > y[b] { i } else { b }));
            }
            assert_eq!(pyramid.extremes(&y, start..end), expected, "{start}..{end}");
        }
        for i in 0..=y.len() {
            assert_eq!(pyramid.next_finite(&y, i), (i..y.len()).find(|&k| y[k].is_finite()));
            assert_eq!(pyramid.previous_finite(&y, i), (0..i).rev().find(|&k| y[k].is_finite()));
        }
    }

    #[test]
    fn outline_keeps_extremes_and_never_bridges_a_gap() {
        let y = samples(50_003);
        let pyramid = Pyramid::new(&y);
        for (visible, pixels) in [(0..50_003, 100), (0..50_003, 1200), (800..1500, 200), (20_000..45_000, 60)] {
            let outline = pyramid.outline(&y, pyramid.detail(visible, pixels));
            let points: Vec<_> = outline.iter().flatten().copied().collect();
            assert!(points.is_sorted_by(|a, b| a < b));
            let (min, max) = pyramid.extremes(&y, 0..y.len()).unwrap();
            assert!(points.contains(&min) && points.contains(&max));
            for pair in outline.windows(2) {
                if let [Some(a), Some(b)] = pair {
                    assert!(y[*a..=*b].iter().all(|v| v.is_finite()), "{a}..{b}");
                }
            }
        }
    }

    #[test]
    fn zooming_in_returns_every_original_sample_and_zoomed_out_stays_small() {
        let y: Vec<f64> = (0..1_000_000).map(|i| (i as f64 * 0.01).sin()).collect();
        let pyramid = Pyramid::new(&y);
        let all = pyramid.outline(&y, pyramid.detail(0..y.len(), 1000));
        assert!(all.len() <= 8 * 1000 + 100, "{}", all.len());
        let zoomed = pyramid.outline(&y, pyramid.detail(500_000..510_000, 1000));
        assert!((500_000..510_000).all(|i| zoomed.binary_search(&Some(i)).is_ok()));
        assert!(zoomed.len() < 20_000, "{}", zoomed.len());
    }

    #[test]
    fn index_range_covers_exactly_the_requested_window() {
        let x = [0.0, 1.0, 2.0, 3.0];
        assert_eq!(index_range(4, |i| x[i], 1.0, 2.0), 1..3);
        assert_eq!(index_range(4, |i| x[i], 1.5, 1.6), 2..2);
        assert_eq!(index_range(4, |i| x[i], -5.0, 9.0), 0..4);
    }
}
