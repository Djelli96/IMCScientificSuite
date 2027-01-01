//! FAMOS-inspired measurement curves with original-sample A/B cursors.
use super::lod::{Detail, Pyramid, index_range, partition};
use crate::analysis::pulse::{MeasuredPeak, PeakMode, measured_peak, time_label};
use crate::data::{Channel, XAxis};
use crate::dsp::decimate_minmax;
use crate::report::fmt_num;
use eframe::egui::{self, Color32, RichText};
use egui_plot::{HLine, Legend, Line, Plot, PlotPoint, PlotPoints, Points, Text, VLine};
use std::{collections::HashMap, sync::Arc};

const COLORS: [Color32; 8] = [
    Color32::from_rgb(0, 83, 166),
    Color32::from_rgb(211, 37, 48),
    Color32::from_rgb(0, 128, 88),
    Color32::from_rgb(145, 64, 160),
    Color32::from_rgb(210, 119, 0),
    Color32::from_rgb(0, 139, 160),
    Color32::from_rgb(65, 65, 65),
    Color32::from_rgb(180, 75, 120),
];

/// Gleiche Farbe in Kanalliste und Kurvenansicht.
pub fn channel_color(index: usize) -> Color32 {
    COLORS[index % COLORS.len()]
}

#[derive(Clone, Debug)]
pub struct CurveSettings {
    pub overlay: bool,
    pub grid: bool,
    pub cursors: bool,
    pub next_b: bool,
    pub a: Option<f64>,
    pub b: Option<f64>,
    pub reset: u64,
}
impl Default for CurveSettings {
    fn default() -> Self {
        Self {
            overlay: false,
            grid: true,
            cursors: false,
            next_b: false,
            a: None,
            b: None,
            reset: 0,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct ChannelStatistics {
    pub min: f64,
    pub max: f64,
    pub sample_rate: Option<f64>,
}

/// Zugriff auf Ausschnitte eines Kanals ohne Durchlauf aller Messwerte je Bild.
struct ChannelCurve {
    /// `None` bei nicht aufsteigender Abszisse (z. B. XY); dort hilft keine Binärsuche.
    pyramid: Option<Pyramid>,
    points: Option<(Option<Detail>, Arc<[PlotPoint]>)>,
    /// Letzte Suchergebnisse für nicht aufsteigende Abszissen
    nearest: HashMap<u64, Option<MeasuredPeak>>,
    peak: Option<(PeakKey, Option<MeasuredPeak>)>,
}

type PeakKey = (Option<(u64, u64)>, PeakMode);

fn is_ascending(channel: &Channel) -> bool {
    match &channel.x {
        XAxis::Uniform { dx, x0 } => *dx > 0.0 && x0.is_finite() && channel.x_at(channel.len()).is_finite(),
        XAxis::Explicit(x) => x.len() == channel.len() && x.iter().all(|v| v.is_finite()) && x.is_sorted(),
    }
}

impl ChannelCurve {
    fn new(channel: &Channel) -> Self {
        Self {
            pyramid: is_ascending(channel).then(|| Pyramid::new(&channel.values)),
            points: None,
            nearest: HashMap::new(),
            peak: None,
        }
    }

    /// Linienzug mit vollem Detail für den sichtbaren Ausschnitt.
    fn points(&mut self, channel: &Channel, visible: (f64, f64), pixels: usize) -> Arc<[PlotPoint]> {
        let detail = self.detail(channel, visible, pixels);
        if let Some((cached, points)) = &self.points
            && *cached == detail
        {
            return points.clone();
        }
        let points: Arc<[PlotPoint]> = match (&self.pyramid, detail) {
            (Some(pyramid), Some(detail)) => {
                let mut previous = 0;
                pyramid
                    .outline(&channel.values, detail)
                    .into_iter()
                    .map(|index| {
                        previous = index.unwrap_or(previous);
                        PlotPoint::new(channel.x_at(previous), index.map_or(f64::NAN, |i| channel.values[i]))
                    })
                    .collect()
            }
            _ => {
                let (x, y) = decimate_minmax(&channel.x_values(), &channel.values, 12_000);
                x.into_iter().zip(y).map(|(x, y)| PlotPoint::new(x, y)).collect()
            }
        };
        self.points = Some((detail, points.clone()));
        points
    }

    fn detail(&self, channel: &Channel, (low, high): (f64, f64), pixels: usize) -> Option<Detail> {
        let pyramid = self.pyramid.as_ref()?;
        let range = index_range(channel.len(), |i| channel.x_at(i), low, high);
        // Je ein Nachbar, damit die Linie bis an den Rand des Ausschnitts reicht.
        Some(pyramid.detail(range.start.saturating_sub(1)..(range.end + 1).min(channel.len()), pixels))
    }

    fn peak(&mut self, channel: &Channel, range: Option<(f64, f64)>, mode: PeakMode) -> Option<MeasuredPeak> {
        let Some(pyramid) = &self.pyramid else {
            let key = (range.map(|(a, b)| (a.to_bits(), b.to_bits())), mode);
            if self.peak.as_ref().is_none_or(|(cached, _)| *cached != key) {
                self.peak = Some((key, measured_peak(channel, range, mode)));
            }
            return self.peak.as_ref().and_then(|(_, peak)| *peak);
        };
        let indices = match range.map(|window| channel.x.snap_window(window)) {
            Some((low, high)) => index_range(channel.len(), |i| channel.x_at(i), low, high),
            None => 0..channel.len(),
        };
        let (min, max) = pyramid.extremes(&channel.values, indices)?;
        let index = match mode {
            PeakMode::Positive => max,
            PeakMode::Negative => min,
            PeakMode::Absolute => {
                let (low, high) = (channel.values[min].abs(), channel.values[max].abs());
                if low > high || low == high && min < max { min } else { max }
            }
        };
        Some(sample(channel, index))
    }

    /// Returns a real acquired point, never an interpolation or a thinned plot point.
    fn nearest(&mut self, channel: &Channel, t: f64) -> Option<MeasuredPeak> {
        if !t.is_finite() {
            return None;
        }
        let Some(pyramid) = &self.pyramid else {
            if self.nearest.len() > 64 {
                self.nearest.clear();
            }
            return *self.nearest.entry(t.to_bits()).or_insert_with(|| nearest_by_scan(channel, t));
        };
        let position = partition(channel.len(), |i| channel.x_at(i) < t);
        let left = pyramid.previous_finite(&channel.values, position);
        let right = pyramid.next_finite(&channel.values, position);
        let index = match (left, right) {
            (Some(left), Some(right)) => {
                if t - channel.x_at(left) <= channel.x_at(right) - t {
                    left
                } else {
                    right
                }
            }
            (left, right) => left.or(right)?,
        };
        Some(sample(channel, index))
    }
}

fn sample(channel: &Channel, index: usize) -> MeasuredPeak {
    MeasuredPeak {
        index,
        time: channel.x_at(index),
        value: channel.values[index],
    }
}

fn nearest_by_scan(ch: &Channel, t: f64) -> Option<MeasuredPeak> {
    (0..ch.len())
        .map(|i| sample(ch, i))
        .filter(|p| p.time.is_finite() && p.value.is_finite())
        .min_by(|a, b| (a.time - t).abs().total_cmp(&(b.time - t).abs()))
}

/// Anzeigedaten je Kanal. Innerhalb einer Datenversion kommen Kanäle nur hinzu, ihre
/// Messwerte bleiben unverändert; die Einträge gelten daher bis zum Versionswechsel.
#[derive(Default)]
pub(super) struct CurveCache {
    revision: Option<Arc<()>>,
    curves: HashMap<usize, ChannelCurve>,
    statistics: HashMap<usize, ChannelStatistics>,
    sample_rates: HashMap<usize, Option<f64>>,
}

impl CurveCache {
    pub fn select(&mut self, revision: &Arc<()>) {
        // The strong handle keeps the address from being reused by another revision.
        if self.revision.as_ref().is_none_or(|current| !Arc::ptr_eq(current, revision)) {
            *self = Self {
                revision: Some(revision.clone()),
                ..Default::default()
            };
        }
    }

    fn curve(&mut self, index: usize, channel: &Channel) -> &mut ChannelCurve {
        self.curves.entry(index).or_insert_with(|| ChannelCurve::new(channel))
    }

    pub fn sample_rate(&mut self, index: usize, channel: &Channel) -> Option<f64> {
        *self.sample_rates.entry(index).or_insert_with(|| channel.sample_rate())
    }

    pub fn statistics(&mut self, index: usize, channel: &Channel) -> ChannelStatistics {
        let sample_rate = self.sample_rate(index, channel);
        *self.statistics.entry(index).or_insert_with(|| {
            let (min, max) = channel
                .values
                .iter()
                .copied()
                .filter(|v| v.is_finite())
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(min, max), value| (min.min(value), max.max(value)));
            ChannelStatistics { min, max, sample_rate }
        })
    }
}

/// Kanalindex und Kanal einer gezeichneten Kurve.
pub(super) type PlotChannel<'a> = (usize, &'a Channel);

pub fn toolbar(ui: &mut egui::Ui, view: &mut CurveSettings, peak: &mut bool, in_view: &mut bool) {
    ui.horizontal_wrapped(|ui| {
        if ui.button(tr!("Alles anzeigen", "Fit all")).clicked() {
            view.reset = view.reset.wrapping_add(1);
        }
        ui.checkbox(&mut view.overlay, tr!("Gleiche Einheiten überlagern", "Overlay matching units"));
        ui.checkbox(&mut view.grid, tr!("Raster", "Grid"));
        ui.checkbox(peak, "Peak");
        if *peak {
            ui.checkbox(in_view, tr!("im Ausschnitt", "in view"));
        }
        ui.separator();
        ui.checkbox(&mut view.cursors, tr!("Messcursor A/B", "Measurement cursors A/B"));
        if view.cursors {
            ui.selectable_value(&mut view.next_b, false, tr!("A setzen", "Set A"));
            ui.selectable_value(&mut view.next_b, true, tr!("B setzen", "Set B"));
            if ui.small_button(tr!("Löschen", "Clear")).clicked() {
                view.a = None;
                view.b = None;
                view.next_b = false;
            }
        }
    });
    ui.weak(if view.cursors {
        tr!(
            "In die Kurve klicken: Cursor rastet am Originalsample ein. Rechts ziehen: Ausschnitt vergrößern.",
            "Click a curve to snap a cursor to an original sample. Drag the right mouse button to zoom a region."
        )
    } else {
        tr!(
            "Mausrad: Zoom · Ziehen: Verschieben · Rechts ziehen: Bereichszoom · Doppelklick: Gesamtansicht",
            "Scroll: zoom · Drag: pan · Right-drag: region zoom · Double-click: fit all"
        )
    });
}

#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut egui::Ui,
    cache: &mut CurveCache,
    channels: &[PlotChannel<'_>],
    id: &str,
    view: &mut CurveSettings,
    show_peak: bool,
    peak_in_view: bool,
    mode: PeakMode,
    height: f32,
) {
    if channels.is_empty() {
        return;
    }
    let (first_index, first_channel) = channels[0];
    let x_unit = first_channel.x_unit.as_str();
    let x_label = if first_channel.x_is_time {
        tr!("Zeit [s]", "Time [s]").to_string()
    } else {
        format!("X [{x_unit}]")
    };
    let mut peak_labels = Vec::new();
    let reset_key = egui::Id::unique((id, "reset"));
    let seen = ui.ctx().data_mut(|d| d.get_temp::<u64>(reset_key));
    let mut plot = Plot::new(id)
        .height(height)
        .show_grid([view.grid, view.grid])
        .show_axes([true, true])
        .x_axis_label(x_label)
        .y_axis_label(first_channel.unit.clone())
        .y_axis_min_width(64.0)
        .legend(Legend::default())
        .set_margin_fraction(egui::vec2(0.025, 0.12))
        .allow_drag(!view.cursors)
        .x_axis_formatter(|v, _| fmt_num(v.value))
        .y_axis_formatter(|v, _| fmt_num(v.value));
    if seen != Some(view.reset) {
        // A newly added curve adopts the time range of the linked group instead of resetting it.
        if seen.is_some() {
            plot = plot.reset();
        }
        ui.ctx().data_mut(|d| d.insert_temp(reset_key, view.reset));
    }
    if channels.iter().all(|(_, channel)| channel.x_is_time) {
        plot = plot.link_axis(egui::Id::unique(("measurement-linked-time", view.reset)), [true, false]);
    }
    let pixels = (ui.available_width() * ui.ctx().pixels_per_point()).max(1.0) as usize;
    let response = egui::Frame::new()
        .fill(Color32::WHITE)
        .stroke(egui::Stroke::new(1.0, Color32::from_gray(188)))
        .inner_margin(6.0)
        .show(ui, |ui| {
            // Curves remain high-contrast even when the surrounding app uses a dark theme.
            ui.style_mut().visuals = egui::Visuals::light();
            ui.style_mut().visuals.extreme_bg_color = Color32::from_rgb(250, 251, 252);
            // Die Anzeigepunkte überleben den Plot-Aufruf, damit sie nicht kopiert werden müssen.
            let arena = std::cell::OnceCell::<Vec<Arc<[PlotPoint]>>>::new();
            let response = plot.show(ui, |pu| {
                let bounds = pu.plot_bounds();
                let visible = (bounds.min()[0], bounds.max()[0]);
                let lines = arena.get_or_init(|| {
                    channels
                        .iter()
                        .map(|&(index, channel)| cache.curve(index, channel).points(channel, visible, pixels))
                        .collect()
                });
                for (&(index, ch), points) in channels.iter().zip(lines) {
                    let color = channel_color(index);
                    // egui's band shapes overshoot the extremes of dense curves by many pixels.
                    pu.line(Line::new(ch.label(), PlotPoints::Borrowed(points)).allow_band(false).width(1.2).color(color));
                    if show_peak {
                        if let Some(p) = cache.curve(index, ch).peak(ch, peak_in_view.then_some(visible), mode) {
                            let label = format!("Peak {} {} · {} {x_unit}", fmt_num(p.value), ch.unit, time_label(p.time));
                            peak_labels.push(format!("{}: {label}", ch.name));
                            pu.points(Points::new(label.clone(), vec![[p.time, p.value]]).radius(4.5).color(color));
                            pu.text(
                                Text::new(
                                    "",
                                    PlotPoint::new(p.time, p.value),
                                    RichText::new(label).color(color).background_color(Color32::from_rgb(255, 255, 225)),
                                )
                                .anchor(if p.value >= 0.0 { egui::Align2::LEFT_TOP } else { egui::Align2::LEFT_BOTTOM })
                                .allow_hover(false),
                            );
                        }
                    }
                }
                if view.cursors {
                    for (target, name, color) in [(view.a, "A", Color32::from_rgb(120, 50, 140)), (view.b, "B", Color32::from_rgb(160, 85, 0))] {
                        if let Some(t) = target
                            && let Some(p) = cache.curve(first_index, first_channel).nearest(first_channel, t)
                        {
                            pu.vline(VLine::new(name, p.time).color(color));
                            pu.hline(HLine::new(name, p.value).color(color));
                            pu.points(Points::new(name, vec![[p.time, p.value]]).radius(4.0).color(color));
                        }
                    }
                    if pu.response().clicked()
                        && let Some(pos) = pu.pointer_coordinate()
                        && let Some(p) = cache.curve(first_index, first_channel).nearest(first_channel, pos.x)
                    {
                        if view.next_b {
                            view.b = Some(p.time);
                        } else {
                            view.a = Some(p.time);
                        }
                        view.next_b = !view.next_b;
                    }
                }
            });
            // Nach Zoom oder Verschieben im selben Bild das passende Detail nachladen.
            let bounds = response.transform.bounds();
            let visible = (bounds.min()[0], bounds.max()[0]);
            if channels.iter().any(|&(index, channel)| {
                let curve = cache.curve(index, channel);
                let wanted = curve.detail(channel, visible, pixels);
                curve.points.as_ref().is_some_and(|(shown, _)| *shown != wanted)
            }) {
                ui.ctx().request_repaint();
            }
            response
        })
        .inner;
    if response.response.double_clicked() {
        ui.ctx().request_repaint();
    }
    if show_peak {
        for label in peak_labels {
            ui.label(RichText::new(label).monospace().size(12.0));
        }
    }
    if view.cursors {
        for &(index, ch) in channels {
            let curve = cache.curve(index, ch);
            let a = view.a.and_then(|t| curve.nearest(ch, t));
            let b = view.b.and_then(|t| curve.nearest(ch, t));
            ui.horizontal_wrapped(|ui| {
                ui.strong(&ch.name);
                if let Some(p) = a {
                    ui.monospace(format!("A: x={} {x_unit} · y={} {}", time_label(p.time), fmt_num(p.value), ch.unit));
                }
                if let Some(p) = b {
                    ui.monospace(format!("B: x={} {x_unit} · y={} {}", time_label(p.time), fmt_num(p.value), ch.unit));
                }
                if let Some((a, b)) = a.zip(b) {
                    ui.monospace(format!(
                        "Δx={} {x_unit} · Δy={} {}",
                        time_label(b.time - a.time),
                        fmt_num(b.value - a.value),
                        ch.unit
                    ));
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Rect, Shape, pos2, vec2};

    fn channel(values: Vec<f64>, x: XAxis) -> Channel {
        Channel {
            name: "I".into(),
            unit: "A".into(),
            comment: String::new(),
            values,
            x,
            x_is_time: true,
            x_unit: "s".into(),
            source_x_unit: "s".into(),
            metadata: Default::default(),
        }
    }

    fn uniform(values: Vec<f64>, dx: f64) -> Channel {
        channel(values, XAxis::Uniform { dx, x0: 0.25 })
    }

    fn selected_cache() -> CurveCache {
        let mut cache = CurveCache::default();
        cache.select(&Arc::new(()));
        cache
    }

    struct Window {
        ctx: egui::Context,
        cache: CurveCache,
        view: CurveSettings,
        frame: u32,
    }

    impl Window {
        fn new() -> Self {
            Self {
                ctx: egui::Context::default(),
                cache: selected_cache(),
                view: CurveSettings::default(),
                frame: 0,
            }
        }

        /// Ein Bild mit einem Diagramm je Kanal; Rückgabe: alle gezeichneten Formen.
        fn draw(&mut self, channels: &[(usize, &Channel)], zoom: f32) -> Vec<egui::epaint::ClippedShape> {
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 900.0))),
                time: Some(f64::from(self.frame)),
                ..Default::default()
            };
            self.frame += 1;
            input.events.push(egui::Event::PointerMoved(pos2(600.0, 150.0)));
            if zoom != 1.0 {
                input.events.push(egui::Event::Zoom(zoom));
            }
            let (cache, view) = (&mut self.cache, &mut self.view);
            let mut output = self.ctx.run_ui(input, |ui| {
                for &(index, channel) in channels {
                    show(
                        ui,
                        cache,
                        &[(index, channel)],
                        &format!("curve-{index}"),
                        view,
                        false,
                        false,
                        PeakMode::Absolute,
                        260.0,
                    );
                }
            });
            output.textures_delta.clear();
            output.shapes
        }

        /// Sichtbarer Zeitbereich des Kanals anhand der zuletzt verwendeten Anzeigepunkte.
        fn detail(&mut self, index: usize, channel: &Channel) -> Option<Detail> {
            self.cache.curve(index, channel).points.as_ref().unwrap().0
        }
    }

    #[test]
    fn cursor_snaps_to_original_sample_not_interpolated_position() {
        let ch = channel(vec![0.0, 42.0, 0.0], XAxis::Explicit(vec![0.0, 0.000002, 0.000003]));
        let p = selected_cache().curve(0, &ch).nearest(&ch, 0.0000019).unwrap();
        assert_eq!((p.index, p.value, p.time), (1, 42.0, 0.000002));
    }

    #[test]
    fn indexed_search_matches_a_scan_of_all_samples() {
        let mut values: Vec<f64> = (0..5000).map(|i| ((i * 7919) % 1009) as f64 - 504.0).collect();
        values[1000..1400].fill(f64::NAN);
        let times = (0..5000).map(|i| i as f64 * 0.01 + f64::from(i % 3) * 0.002).collect();
        let unsorted = (0..5000).map(|i| f64::from((i * 31) % 5000)).collect();
        for ch in [
            uniform(values.clone(), 0.01),
            channel(values.clone(), XAxis::Explicit(times)),
            channel(values.clone(), XAxis::Explicit(unsorted)),
        ] {
            let mut curve = ChannelCurve::new(&ch);
            for t in [-1.0, 0.25, 7.123, 10.3, 12.4, 14.2499, 33.33, 99.0] {
                let (found, expected) = (curve.nearest(&ch, t).unwrap(), nearest_by_scan(&ch, t).unwrap());
                assert_eq!(found.index, expected.index, "t = {t}");
            }
            for range in [None, Some((0.3, 0.9)), Some((10.5, 13.9)), Some((12.0, 30.0)), Some((60.0, 70.0))] {
                for mode in [PeakMode::Absolute, PeakMode::Positive, PeakMode::Negative] {
                    let (found, expected) = (curve.peak(&ch, range, mode), measured_peak(&ch, range, mode));
                    assert_eq!(found.map(|p| p.index), expected.map(|p| p.index), "{range:?} {mode:?}");
                }
            }
        }
    }

    #[test]
    fn dense_curves_stay_within_the_measured_extremes() {
        let data = crate::gui::state::LoadedData::demo().unwrap();
        let ch = data.ds.find("Spannung L1").unwrap();
        let mut window = Window::new();
        let shapes = (0..3).map(|_| window.draw(&[(0, ch)], 1.0)).last().unwrap();
        let mut curves = 0;
        for clipped in shapes {
            let bounds = match &clipped.shape {
                Shape::Path(path) if path.points.len() > 1000 => Rect::from_points(&path.points),
                Shape::Band(_) => panic!("band shapes overshoot the measured extremes"),
                _ => continue,
            };
            curves += 1;
            for primitive in window.ctx.tessellate(vec![clipped], 1.0) {
                if let egui::epaint::Primitive::Mesh(mesh) = primitive.primitive {
                    assert!(mesh.vertices.iter().all(|v| bounds.expand(2.0).y_range().contains(v.pos.y)));
                }
            }
        }
        assert_eq!(curves, 1);
    }

    #[test]
    fn zooming_loads_original_samples_and_fit_all_restores_the_overview() {
        let ch = uniform((0..2_000_000).map(|i| (i as f64 * 0.003).sin()).collect(), 1e-5);
        let mut window = Window::new();
        (0..3).for_each(|_| drop(window.draw(&[(0, &ch)], 1.0)));
        let overview = window.detail(0, &ch);
        assert!(window.cache.curve(0, &ch).points.as_ref().unwrap().1.len() < 12_000);
        (0..5).for_each(|_| drop(window.draw(&[(0, &ch)], 8.0)));
        (0..3).for_each(|_| drop(window.draw(&[(0, &ch)], 1.0)));
        let (_, points) = window.cache.curve(0, &ch).points.clone().unwrap();
        let steps = points.windows(2).filter(|pair| (pair[1].x - pair[0].x - 1e-5).abs() < 1e-9).count();
        assert!(steps > 50, "{steps}");
        window.view.reset += 1;
        (0..3).for_each(|_| drop(window.draw(&[(0, &ch)], 1.0)));
        assert_eq!(window.detail(0, &ch), overview);
    }

    #[test]
    fn adding_a_channel_keeps_the_zoomed_time_range() {
        let ch = uniform((0..200_000).map(|i| (i as f64 * 0.003).sin()).collect(), 1e-5);
        let mut window = Window::new();
        (0..3).for_each(|_| drop(window.draw(&[(0, &ch)], 1.0)));
        (0..3).for_each(|_| drop(window.draw(&[(0, &ch)], 4.0)));
        (0..3).for_each(|_| drop(window.draw(&[(0, &ch)], 1.0)));
        let zoomed = window.detail(0, &ch);
        (0..4).for_each(|_| drop(window.draw(&[(0, &ch), (1, &ch)], 1.0)));
        assert_eq!(window.detail(0, &ch), zoomed);
        assert_eq!(window.detail(1, &ch), zoomed);
    }

    #[test]
    fn cached_curves_survive_added_channels_and_end_with_the_data_revision() {
        let ch = uniform(vec![1.0, 3.0], 1.0);
        let revision = Arc::new(());
        let mut cache = CurveCache::default();
        cache.select(&revision);
        let first = cache.curve(0, &ch).points(&ch, (0.0, 1.0), 100);
        assert_eq!(cache.statistics(0, &ch).max, 3.0);
        cache.select(&revision);
        assert!(Arc::ptr_eq(&first, &cache.curve(0, &ch).points(&ch, (0.0, 1.0), 100)));
        let changed = uniform(vec![1.0, 5.0], 1.0);
        cache.select(&Arc::new(()));
        assert_eq!(cache.curve(0, &changed).points(&changed, (0.0, 1.0), 100)[1].y, 5.0);
        assert_eq!(cache.statistics(0, &changed).max, 5.0);
    }
}
