//! Kanal-Rechner: berechnet neue Kanäle aus Formeln, z. B.
//! `[Spannung L1] * [Strom L1]`, `sqrt(ax^2 + ay^2 + az^2)` oder `(p - 1.013) * 100`.
//!
//! Kanäle werden über ihren Namen angesprochen – in eckigen Klammern, wenn der Name
//! Leerzeichen oder Sonderzeichen enthält. Der erste verwendete Kanal bestimmt das
//! Zeitraster; alle anderen werden bei Bedarf linear darauf interpoliert.

use anyhow::{Result, anyhow, bail, ensure};

use crate::data::{Channel, Dataset, XAxis};
use crate::dsp;

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(f64),
    Ident(String),
    Chan(String),
    Op(char),
    LParen,
    RParen,
    Comma,
}

fn lex(s: &str) -> Result<Vec<Tok>> {
    let c: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < c.len() {
        let ch = c[i];
        match ch {
            ' ' | '\t' => i += 1,
            '+' | '-' | '*' | '/' | '^' => {
                out.push(Tok::Op(ch));
                i += 1;
            }
            '(' => {
                out.push(Tok::LParen);
                i += 1;
            }
            ')' => {
                out.push(Tok::RParen);
                i += 1;
            }
            ',' | ';' => {
                out.push(Tok::Comma);
                i += 1;
            }
            '[' => {
                let end = c[i + 1..]
                    .iter()
                    .position(|&x| x == ']')
                    .ok_or_else(|| anyhow!(tr!("']' fehlt", "Missing ']'")))?;
                out.push(Tok::Chan(c[i + 1..i + 1 + end].iter().collect::<String>().trim().to_string()));
                i += end + 2;
            }
            d if d.is_ascii_digit() || d == '.' => {
                let st = i;
                while i < c.len() && (c[i].is_ascii_digit() || c[i] == '.') {
                    i += 1;
                }
                if i < c.len() && (c[i] == 'e' || c[i] == 'E') {
                    let save = i;
                    i += 1;
                    if i < c.len() && (c[i] == '+' || c[i] == '-') {
                        i += 1;
                    }
                    if i < c.len() && c[i].is_ascii_digit() {
                        while i < c.len() && c[i].is_ascii_digit() {
                            i += 1;
                        }
                    } else {
                        i = save;
                    }
                }
                let t: String = c[st..i].iter().collect();
                out.push(Tok::Num(
                    t.parse().map_err(|_| anyhow!(tr_fmt!("Ungültige Zahl '{t}'", "Invalid number '{t}'")))?,
                ));
            }
            a if a.is_alphanumeric() || a == '_' => {
                let st = i;
                while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_' || c[i] == '.') {
                    i += 1;
                }
                out.push(Tok::Ident(c[st..i].iter().collect()));
            }
            _ => bail!(tr_fmt!("Unerwartetes Zeichen '{ch}'", "Unexpected character '{ch}'")),
        }
    }
    Ok(out)
}

#[derive(Clone, Debug)]
enum Expr {
    Num(f64),
    Chan(String),
    Neg(Box<Expr>),
    Bin(char, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
}

struct Parser {
    t: Vec<Tok>,
    p: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.p)
    }
    fn next(&mut self) -> Option<Tok> {
        let t = self.t.get(self.p).cloned();
        self.p += 1;
        t
    }
    fn expr(&mut self) -> Result<Expr> {
        let mut l = self.term()?;
        while let Some(Tok::Op(o @ ('+' | '-'))) = self.peek().cloned() {
            self.p += 1;
            l = Expr::Bin(o, Box::new(l), Box::new(self.term()?));
        }
        Ok(l)
    }
    fn term(&mut self) -> Result<Expr> {
        let mut l = self.unary()?;
        while let Some(Tok::Op(o @ ('*' | '/'))) = self.peek().cloned() {
            self.p += 1;
            l = Expr::Bin(o, Box::new(l), Box::new(self.unary()?));
        }
        Ok(l)
    }
    fn unary(&mut self) -> Result<Expr> {
        match self.peek() {
            Some(Tok::Op('-')) => {
                self.p += 1;
                Ok(Expr::Neg(Box::new(self.unary()?)))
            }
            Some(Tok::Op('+')) => {
                self.p += 1;
                self.unary()
            }
            _ => self.power(),
        }
    }
    fn power(&mut self) -> Result<Expr> {
        let base = self.atom()?;
        if let Some(Tok::Op('^')) = self.peek() {
            self.p += 1;
            return Ok(Expr::Bin('^', Box::new(base), Box::new(self.unary()?)));
        }
        Ok(base)
    }
    fn atom(&mut self) -> Result<Expr> {
        match self.next() {
            Some(Tok::Num(v)) => Ok(Expr::Num(v)),
            Some(Tok::Chan(n)) => Ok(Expr::Chan(n)),
            Some(Tok::LParen) => {
                let e = self.expr()?;
                ensure!(self.next() == Some(Tok::RParen), tr!("')' fehlt", "Missing ')'"));
                Ok(e)
            }
            Some(Tok::Ident(name)) => {
                if let Some(Tok::LParen) = self.peek() {
                    self.p += 1;
                    let mut args = Vec::new();
                    if self.peek() != Some(&Tok::RParen) {
                        loop {
                            args.push(self.expr()?);
                            match self.next() {
                                Some(Tok::Comma) => continue,
                                Some(Tok::RParen) => break,
                                _ => bail!(tr_fmt!("',' oder ')' erwartet in {name}(…)", "Expected ',' or ')' in {name}(…)")),
                            }
                        }
                    } else {
                        self.p += 1;
                    }
                    Ok(Expr::Call(name.to_lowercase(), args))
                } else {
                    Ok(Expr::Chan(name))
                }
            }
            Some(t) => bail!(tr_fmt!("Unerwartet: {t:?}", "Unexpected token: {t:?}")),
            None => bail!(tr!("Formel unvollständig", "Incomplete formula")),
        }
    }
}

#[derive(Clone, Debug)]
enum Val {
    S(f64),
    V(Vec<f64>),
}

impl Val {
    fn on_grid(self, samples: usize) -> Result<Vec<f64>> {
        match self {
            Self::S(value) => Ok(vec![value; samples]),
            Self::V(values) => {
                ensure!(
                    values.len() == samples,
                    tr!("Ergebnislänge passt nicht zur X-Achse", "Result length does not match the X axis")
                );
                Ok(values)
            }
        }
    }
}

struct Ctx<'a> {
    ds: &'a Dataset,
    base: Option<Channel>,
    inputs: Vec<String>,
    /// Kanal und Grenzfrequenz, wenn ein schneller Kanal vor dem Ausdünnen gefiltert wurde
    filtered: Vec<String>,
}

impl Ctx<'_> {
    fn channel(&mut self, name: &str) -> Result<Val> {
        let lname = name.to_lowercase();
        if let Some(ch) = self.ds.find(name).or_else(|| self.ds.find_loose(name)) {
            if !self.inputs.contains(&ch.name) {
                self.inputs.push(ch.name.clone());
            }
            ensure!(
                !ch.is_empty(),
                tr_fmt!("Kanal '{}': keine Werte zum Berechnen", "Channel '{}': no samples for calculation", ch.name)
            );
            if let XAxis::Explicit(x) = &ch.x {
                ensure!(
                    x.len() == ch.len() && x.iter().all(|v| v.is_finite()),
                    tr_fmt!("Kanal '{}': ungültige X-Koordinaten", "Channel '{}': invalid X coordinates", ch.name)
                );
            } else if let XAxis::Uniform { dx, x0 } = ch.x {
                ensure!(
                    dx.is_finite() && x0.is_finite() && (!ch.x_is_time || dx > 0.0),
                    tr_fmt!("Kanal '{}': ungültige X-Achse", "Channel '{}': invalid X axis", ch.name)
                );
            }
            let Some(base) = &self.base else {
                self.base = Some(ch.clone());
                return Ok(Val::V(ch.values.clone()));
            };
            ensure!(
                ch.x_is_time == base.x_is_time && ch.x_unit == base.x_unit,
                tr_fmt!(
                    "Die Kanäle '{}' und '{}' haben unterschiedliche X-Einheiten",
                    "Channels '{}' and '{}' have incompatible X units",
                    base.name,
                    ch.name
                )
            );
            // Metadata in legacy JSON may carry the common trigger on Dataset.
            let clock_channel = |channel: &Channel| {
                let mut metadata = channel.metadata.for_derived_channel(false);
                metadata.trigger_time = metadata.trigger_time.or_else(|| self.ds.trigger_time.clone());
                // trigger_time_offset only reads the clock metadata: avoid copying
                // full ADC/sample arrays merely to resolve the legacy fallback.
                Channel {
                    name: channel.name.clone(),
                    unit: String::new(),
                    comment: String::new(),
                    values: Vec::new(),
                    x: XAxis::Uniform { dx: 1.0, x0: 0.0 },
                    x_is_time: true,
                    x_unit: "s".into(),
                    source_x_unit: "s".into(),
                    metadata,
                }
            };
            let offset = if ch.x_is_time {
                crate::data::trigger_time_offset(&clock_channel(base), &clock_channel(ch))?
            } else {
                0.0
            };
            let same = ch.len() == base.len() && ch.x == base.x && offset == 0.0;
            if same {
                return Ok(Val::V(ch.values.clone()));
            }
            let xs: Vec<_> = ch.x_values().into_iter().map(|x| x + offset).collect();
            ensure!(
                xs.iter().all(|x| x.is_finite()) && xs.windows(2).all(|p| p[1] > p[0]),
                tr_fmt!(
                    "Kanal '{}': Interpolation benötigt eine endliche, streng aufsteigende X-Achse",
                    "Channel '{}': interpolation requires a strictly increasing finite X axis",
                    ch.name
                )
            );
            let breaks = segment_breaks(ch);
            let filtered = base
                .dx()
                .filter(|step| ch.dx().is_some_and(|dx| *step > dx * 1.001))
                .map(|step| antialias(&xs, &ch.values, &breaks, step))
                .transpose()?;
            if let Some(step) = base.dx().filter(|_| filtered.is_some()) {
                let unit = if base.x_is_time { "Hz".to_string() } else { format!("1/{}", base.x_unit) };
                self.filtered.push(tr_fmt!(
                    "{}: Anti-Aliasing-Tiefpass {} {unit}",
                    "{}: anti-aliasing low-pass {} {unit}",
                    ch.name,
                    crate::report::fmt_num(ANTIALIAS_FRACTION / step)
                ));
            }
            let values = filtered.as_deref().unwrap_or(&ch.values);
            Ok(Val::V(
                base.x_values()
                    .iter()
                    .map(|t| {
                        if *t < xs[0] || *t > xs[xs.len() - 1] {
                            f64::NAN
                        } else {
                            dsp::interp_with_breaks(*t, &xs, values, &breaks)
                        }
                    })
                    .collect(),
            ))
        } else {
            match lname.as_str() {
                "pi" => Ok(Val::S(std::f64::consts::PI)),
                "e" => Ok(Val::S(std::f64::consts::E)),
                "g0" => Ok(Val::S(super::quantity::G0)),
                "t" | "zeit" => {
                    let base = self.base.as_ref().ok_or_else(|| {
                        anyhow!(tr!(
                            "'t' braucht vorher einen Kanal in der Formel",
                            "'t' requires a channel earlier in the formula"
                        ))
                    })?;
                    Ok(Val::V(base.x_values()))
                }
                _ => bail!(tr_fmt!("Unbekannter Kanal oder Name '{name}'", "Unknown channel or name '{name}'")),
            }
        }
    }

    fn eval(&mut self, e: &Expr) -> Result<Val> {
        Ok(match e {
            Expr::Num(v) => Val::S(*v),
            Expr::Chan(n) => self.channel(n)?,
            Expr::Neg(a) => map1(self.eval(a)?, |x| -x),
            Expr::Bin(op, a, b) => {
                let (a, b) = (self.eval(a)?, self.eval(b)?);
                let f: fn(f64, f64) -> f64 = match op {
                    '+' => |x, y| x + y,
                    '-' => |x, y| x - y,
                    '*' => |x, y| x * y,
                    '/' => |x, y| x / y,
                    _ => f64::powf,
                };
                map2(a, b, f)?
            }
            Expr::Call(name, args) => {
                let vals: Vec<Val> = args.iter().map(|a| self.eval(a)).collect::<Result<_>>()?;
                let one = |vals: &[Val]| -> Result<Val> {
                    ensure!(vals.len() == 1, tr_fmt!("{name}() erwartet ein Argument", "{name}() expects one argument"));
                    Ok(vals[0].clone())
                };
                match name.as_str() {
                    "abs" => map1(one(&vals)?, f64::abs),
                    "sqrt" => map1(one(&vals)?, f64::sqrt),
                    "sin" => map1(one(&vals)?, f64::sin),
                    "cos" => map1(one(&vals)?, f64::cos),
                    "tan" => map1(one(&vals)?, f64::tan),
                    "exp" => map1(one(&vals)?, f64::exp),
                    "ln" => map1(one(&vals)?, f64::ln),
                    "log" | "log10" => map1(one(&vals)?, f64::log10),
                    "db" => map1(one(&vals)?, |x| 20.0 * x.abs().log10()),
                    // f64::signum(0) wäre 1
                    "sign" => map1(one(&vals)?, |x| if x == 0.0 { 0.0 } else { x.signum() }),
                    "min" | "max" | "atan2" | "pow" => {
                        ensure!(vals.len() == 2, tr_fmt!("{name}() erwartet zwei Argumente", "{name}() expects two arguments"));
                        let f: fn(f64, f64) -> f64 = match name.as_str() {
                            // f64::min/max würden Fehlwerte durch den anderen Operanden ersetzen
                            "min" => |x, y| if x.is_nan() || y.is_nan() { f64::NAN } else { x.min(y) },
                            "max" => |x, y| if x.is_nan() || y.is_nan() { f64::NAN } else { x.max(y) },
                            "atan2" => f64::atan2,
                            _ => f64::powf,
                        };
                        map2(vals[0].clone(), vals[1].clone(), f)?
                    }
                    // Funktionen über den ganzen Kanal
                    "mean" => Val::S(dsp::mean(&dsp::finite(&vec_of(one(&vals)?)))),
                    "rms" => Val::S(dsp::rms(&dsp::finite(&vec_of(one(&vals)?)))),
                    "detrend" => {
                        let value = one(&vals)?;
                        let mean = match &value {
                            Val::S(value) => *value,
                            Val::V(values) => dsp::mean(&dsp::finite(values)),
                        };
                        map1(value, |sample| if sample.is_finite() { sample - mean } else { f64::NAN })
                    }
                    "diff" | "integral" => {
                        let base = self
                            .base
                            .as_ref()
                            .ok_or_else(|| anyhow!(tr_fmt!("{name}() braucht einen Kanal", "{name}() requires a channel")))?;
                        let v = one(&vals)?.on_grid(base.len())?;
                        let dt = recorded_intervals(base, &v);
                        Val::V(if name == "diff" {
                            derivative_intervals(&v, &dt)
                        } else {
                            integrate_intervals(&v, &dt)
                        })
                    }
                    _ => bail!(tr_fmt!("Unbekannte Funktion '{name}'", "Unknown function '{name}'")),
                }
            }
        })
    }
}

/// Grenzfrequenz bezogen auf die Zielrate, wie beim Neuabtasten (`resampling`).
const ANTIALIAS_FRACTION: f64 = 0.4;
const ANTIALIAS_ORDER: usize = 6;

/// Tiefpass vor dem Ausdünnen auf das gröbere Raster `step`. Lücken und Segmentgrenzen
/// trennen die Blöcke. Blöcke ohne gleichmäßiges Raster oder mit zu wenigen Werten für
/// das Filter werden über ± `step`/2 gemittelt.
fn antialias(xs: &[f64], values: &[f64], breaks: &[bool], step: f64) -> Result<Vec<f64>> {
    let mut out = values.to_vec();
    let mut start = 0;
    while start < values.len() {
        if !values[start].is_finite() {
            start += 1;
            continue;
        }
        let end = (start + 1..values.len()).find(|&i| breaks[i] || !values[i].is_finite()).unwrap_or(values.len());
        let (x, y) = (&xs[start..end], &values[start..end]);
        let dx = (x[x.len() - 1] - x[0]) / (x.len().max(2) - 1) as f64;
        let uniform = x.windows(2).all(|p| ((p[1] - p[0]) - dx).abs() <= 0.05 * dx);
        if uniform && y.len() > 3 * (ANTIALIAS_ORDER + 1) {
            if dx < step {
                out[start..end].copy_from_slice(&dsp::filter::lowpass(y, 1.0 / dx, ANTIALIAS_FRACTION / step, ANTIALIAS_ORDER)?);
            }
        } else {
            let (mut lo, mut hi) = (0, 0);
            let mut sum = 0.0;
            for (i, center) in x.iter().enumerate() {
                while hi < x.len() && x[hi] <= center + 0.5 * step {
                    sum += y[hi];
                    hi += 1;
                }
                while x[lo] < center - 0.5 * step {
                    sum -= y[lo];
                    lo += 1;
                }
                out[start + i] = sum / (hi - lo) as f64;
            }
        }
        start = end;
    }
    Ok(out)
}

fn segment_breaks(base: &Channel) -> Vec<bool> {
    let mut breaks = vec![false; base.len()];
    for segment in &base.metadata.segments {
        if let Some(value) = breaks.get_mut(segment.start) {
            *value = true;
        }
        if let Some(value) = breaks.get_mut(segment.start.saturating_add(segment.len)) {
            *value = true;
        }
    }
    breaks
}

/// Intervals with two recorded values and no intervening segment boundary.
fn recorded_intervals(base: &Channel, values: &[f64]) -> Vec<Option<f64>> {
    let breaks = segment_breaks(base);
    values
        .windows(2)
        .enumerate()
        .map(|(index, pair)| {
            let step = base.x_at(index + 1) - base.x_at(index);
            (!breaks[index + 1] && pair[0].is_finite() && pair[1].is_finite() && step.is_finite() && step != 0.0).then_some(step)
        })
        .collect()
}

fn derivative_intervals(values: &[f64], intervals: &[Option<f64>]) -> Vec<f64> {
    values
        .iter()
        .enumerate()
        .map(|(index, &value)| {
            if !value.is_finite() {
                return f64::NAN;
            }
            let before = index.checked_sub(1).and_then(|left| intervals[left]);
            let after = intervals.get(index).copied().flatten();
            match (before, after) {
                (Some(before), Some(after)) if (before + after).is_finite() && before + after != 0.0 => {
                    (values[index + 1] - values[index - 1]) / (before + after)
                }
                (_, Some(after)) => (values[index + 1] - value) / after,
                (Some(before), None) => (value - values[index - 1]) / before,
                (None, None) => f64::NAN,
            }
        })
        .collect()
}

fn integrate_intervals(values: &[f64], intervals: &[Option<f64>]) -> Vec<f64> {
    let mut sum = 0.0;
    values
        .iter()
        .enumerate()
        .map(|(index, &value)| {
            if !value.is_finite() {
                return f64::NAN;
            }
            if let Some((left, step)) = index.checked_sub(1).and_then(|left| intervals[left].map(|step| (left, step))) {
                sum += values[left].midpoint(value) * step;
            }
            sum
        })
        .collect()
}

fn vec_of(v: Val) -> Vec<f64> {
    match v {
        Val::S(s) => vec![s],
        Val::V(v) => v,
    }
}

fn map1(v: Val, f: impl Fn(f64) -> f64) -> Val {
    match v {
        Val::S(s) => Val::S(f(s)),
        Val::V(v) => Val::V(v.into_iter().map(f).collect()),
    }
}

fn map2(a: Val, b: Val, f: fn(f64, f64) -> f64) -> Result<Val> {
    Ok(match (a, b) {
        (Val::S(x), Val::S(y)) => Val::S(f(x, y)),
        (Val::V(x), Val::S(y)) => Val::V(x.into_iter().map(|v| f(v, y)).collect()),
        (Val::S(x), Val::V(y)) => Val::V(y.into_iter().map(|v| f(x, v)).collect()),
        (Val::V(x), Val::V(y)) => {
            ensure!(
                x.len() == y.len(),
                tr_fmt!(
                    "Kanäle unterschiedlich lang ({} / {})",
                    "Channels have different lengths ({} / {})",
                    x.len(),
                    y.len()
                )
            );
            Val::V(x.into_iter().zip(y).map(|(a, b)| f(a, b)).collect())
        }
    })
}

/// Berechnet einen neuen Kanal aus `formula`.
pub fn compute(ds: &Dataset, formula: &str, name: &str, unit: &str) -> Result<Channel> {
    let toks = lex(formula)?;
    ensure!(!toks.is_empty(), tr!("Formel ist leer", "Formula is empty"));
    let mut p = Parser { t: toks, p: 0 };
    let e = p.expr()?;
    ensure!(
        p.p == p.t.len(),
        tr_fmt!(
            "Unerwarteter Rest in der Formel ab Position {}",
            "Unexpected token in formula at position {}",
            p.p + 1
        )
    );
    let mut ctx = Ctx {
        ds,
        base: None,
        inputs: Vec::new(),
        filtered: Vec::new(),
    };
    let v = ctx.eval(&e)?;
    let base = ctx
        .base
        .ok_or_else(|| anyhow!(tr!("Die Formel verwendet keinen Kanal", "The formula does not use a channel")))?;
    let values = v.on_grid(base.len())?;
    Ok(Channel {
        name: name.to_string(),
        unit: unit.to_string(),
        comment: {
            let mut comment = tr_fmt!("berechnet: {formula}", "calculated: {formula}");
            ctx.filtered.dedup();
            for note in &ctx.filtered {
                comment.push_str(&format!(" ({note})"));
            }
            comment
        },
        values,
        x: match &base.x {
            XAxis::Uniform { dx, x0 } => XAxis::Uniform { dx: *dx, x0: *x0 },
            XAxis::Explicit(x) => XAxis::Explicit(x.clone()),
        },
        x_is_time: base.x_is_time,
        x_unit: base.x_unit.clone(),
        source_x_unit: base.source_x_unit.clone(),
        metadata: {
            let mut metadata = base.metadata.for_derived_channel(true);
            metadata.trigger_time = metadata.trigger_time.or_else(|| ds.trigger_time.clone());
            metadata.derivation = Some(crate::data::Derivation::new(
                ctx.inputs,
                crate::data::DerivationOperation::Formula { expression: formula.into() },
            ));
            metadata
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calculator_broadcasts_scalars_and_rejects_mismatched_results() {
        assert_eq!(Val::S(3.0).on_grid(4).unwrap(), [3.0; 4]);
        assert!(Val::V(vec![3.0]).on_grid(4).is_err());
    }

    #[test]
    fn calculator_channel_validation_is_localized() {
        let channel = ch("Empty", Vec::new());
        let dataset = Dataset {
            channels: vec![channel],
            ..Default::default()
        };
        let problem = compute(&dataset, "[Empty]", "Output", "V").unwrap_err().to_string();
        assert_eq!(
            problem,
            tr!("Kanal 'Empty': keine Werte zum Berechnen", "Channel 'Empty': no samples for calculation")
        );
    }

    fn ch(name: &str, v: Vec<f64>) -> Channel {
        Channel {
            name: name.into(),
            unit: "V".into(),
            comment: String::new(),
            values: v,
            x: XAxis::Uniform { dx: 0.001, x0: 0.0 },
            x_is_time: true,
            x_unit: "s".into(),
            source_x_unit: "ms".into(),
            metadata: Default::default(),
        }
    }

    #[test]
    fn calculus_uses_recorded_intervals_and_does_not_integrate_between_segments() {
        let mut channel = ch("X", vec![1.0; 4]);
        channel.x = XAxis::Explicit(vec![0.0, 1.0, 10.0, 11.0]);
        let mut dataset = Dataset {
            channels: vec![channel],
            ..Default::default()
        };
        assert_eq!(compute(&dataset, "integral([X])", "I", "V*s").unwrap().values, [0.0, 1.0, 10.0, 11.0]);
        assert_eq!(compute(&dataset, "diff([X] * t)", "D", "V/s").unwrap().values, [1.0; 4]);
        dataset.channels[0].metadata.segments = vec![
            crate::data::Segment {
                start: 0,
                len: 2,
                x0: 0.0,
                add_time: 0.0,
            },
            crate::data::Segment {
                start: 2,
                len: 2,
                x0: 10.0,
                add_time: 0.0,
            },
        ];
        assert_eq!(compute(&dataset, "integral([X])", "I", "V*s").unwrap().values, [0.0, 1.0, 1.0, 2.0]);
    }

    #[test]
    fn calculator_reductions_and_integral_ignore_missing_values() {
        let mut channel = ch("X", vec![1.0, 3.0, f64::NAN, 3.0, 1.0]);
        channel.x = XAxis::Uniform { dx: 1.0, x0: 0.0 };
        let dataset = Dataset {
            channels: vec![channel],
            ..Default::default()
        };
        assert_eq!(compute(&dataset, "mean([X])", "M", "V").unwrap().values, [2.0; 5]);
        assert_eq!(compute(&dataset, "rms([X])", "R", "V").unwrap().values, [5.0_f64.sqrt(); 5]);
        let detrend = compute(&dataset, "detrend([X])", "D", "V").unwrap().values;
        assert_eq!(detrend[..2], [-1.0, 1.0]);
        assert!(detrend[2].is_nan());
        assert_eq!(detrend[3..], [1.0, -1.0]);
        let integral = compute(&dataset, "integral([X])", "I", "V*s").unwrap().values;
        assert_eq!(integral[..2], [0.0, 2.0]);
        assert!(integral[2].is_nan());
        assert_eq!(integral[3..], [2.0, 4.0]);
    }

    #[test]
    fn calculator_preserves_recorded_values_but_never_interpolates_across_segments() {
        let a = ch("a", vec![0.0; 7]);
        let mut b = ch("b", vec![1.0, 3.0, 7.0, 9.0]);
        b.x = XAxis::Uniform { dx: 0.002, x0: 0.0 };
        b.metadata.segments = vec![
            crate::data::Segment {
                start: 0,
                len: 2,
                x0: 0.0,
                add_time: 0.0,
            },
            crate::data::Segment {
                start: 2,
                len: 2,
                x0: 0.004,
                add_time: 0.0,
            },
        ];
        let ds = Dataset {
            channels: vec![a, b],
            ..Default::default()
        };
        let sum = compute(&ds, "a+b", "sum", "V").unwrap();
        assert_eq!(sum.values[..3], [1.0, 2.0, 3.0]);
        assert!(sum.values[3].is_nan());
        assert_eq!(sum.values[4..], [7.0, 8.0, 9.0]);
    }

    #[test]
    fn formulas() {
        let ds = Dataset {
            channels: vec![
                ch("Spannung L1", vec![1.0, 2.0, 3.0]),
                ch("ax", vec![3.0, 0.0, 1.0]),
                ch("ay", vec![4.0, 1.0, 0.0]),
            ],
            ..Default::default()
        };
        let c = compute(&ds, "[Spannung L1] * 2 + 1", "y", "V").unwrap();
        assert_eq!(c.values, vec![3.0, 5.0, 7.0]);
        let c = compute(&ds, "sqrt(ax^2 + ay^2)", "betrag", "g").unwrap();
        assert_eq!(c.values, vec![5.0, 1.0, 1.0]);
        let c = compute(&ds, "-2^2 + ax * 2 - mean(ay) * 0", "z", "").unwrap();
        assert_eq!(c.values, vec![2.0, -4.0, -2.0]);
        assert!(compute(&ds, "foo + 1", "x", "").is_err());
        assert!(compute(&ds, "1 + 2", "x", "").is_err());
    }

    #[test]
    fn calculation_aligns_independent_trigger_clocks_and_keeps_base_metadata() {
        let mut a = ch("a", vec![1.0, 2.0, 3.0, 4.0]);
        a.metadata.group = 17;
        a.metadata.segments.push(crate::data::Segment {
            start: 0,
            len: 4,
            x0: 0.0,
            add_time: 0.0,
        });
        a.metadata.exact_integers = Some(crate::data::ExactIntegers::Signed(vec![1, 2, 3, 4]));
        a.metadata.properties.insert("factor".into(), "10".into());
        let mut b = ch("b", vec![10.0, 20.0, 30.0, 40.0]);
        b.metadata.trigger_time = Some("2026-12-07T10:00:00.001Z".into());
        let dataset = Dataset {
            channels: vec![a, b],
            trigger_time: Some("2026-12-07T10:00:00Z".into()),
            ..Default::default()
        };
        let derived = compute(&dataset, "a+b", "sum", "V").unwrap();
        assert!(derived.values[0].is_nan());
        assert_eq!(&derived.values[1..], &[12.0, 23.0, 34.0]);
        assert_eq!(derived.metadata.group, 17);
        assert_eq!(derived.metadata.trigger_time, dataset.trigger_time);
        assert_eq!(derived.metadata.segments.len(), 1);
        assert!(derived.metadata.exact_integers.is_none());
        assert!(derived.metadata.properties.is_empty());
    }

    #[test]
    fn empty_secondary_channel_is_an_error_and_spatial_axes_ignore_utc_offsets() {
        let dataset = Dataset {
            channels: vec![ch("a", vec![1.0, 2.0]), ch("b", Vec::new())],
            ..Default::default()
        };
        assert!(compute(&dataset, "a+b", "sum", "V").is_err());
        let mut a = ch("a", vec![1.0, 2.0]);
        let mut b = ch("b", vec![10.0, 20.0]);
        for channel in [&mut a, &mut b] {
            channel.x_is_time = false;
            channel.x_unit = "m".into();
        }
        a.metadata.trigger_time = Some("2026-12-07T10:00:00Z".into());
        b.metadata.trigger_time = Some("2026-12-07T11:00:00Z".into());
        let dataset = Dataset {
            channels: vec![a, b],
            ..Default::default()
        };
        assert_eq!(compute(&dataset, "a+b", "sum", "V").unwrap().values, vec![11.0, 22.0]);
    }
}
