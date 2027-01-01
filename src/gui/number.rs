//! Zahleneingabe mit Dezimalkomma oder -punkt.

use eframe::egui::{DragValue, emath};

fn without_separators(text: &str, separator: char) -> String {
    text.chars().filter(|c| *c != separator).collect()
}

/// Ziffern in Dreiergruppen, z. B. `1.000` oder `12,000,000`.
fn is_grouped(text: &str, separator: char) -> bool {
    let mut groups = text.trim_start_matches(['-', '+']).split(separator);
    let digits = |group: &str| group.bytes().all(|b| b.is_ascii_digit());
    groups.next().is_some_and(|first| (1..=3).contains(&first.len()) && digits(first)) && groups.all(|group| group.len() == 3 && digits(group))
}

/// Liest `0,5`, `0.5`, `1.234,5` und `1,234.5`. Ein einzelnes Trennzeichen gilt immer als
/// Dezimalzeichen; bei ganzzahligen Feldern trennt es vollständige Dreiergruppen.
pub fn parse(text: &str, integral: bool) -> Option<f64> {
    let text: String = text.chars().filter(|c| !c.is_whitespace()).map(|c| if c == '−' { '-' } else { c }).collect();
    let normalized = match (text.rfind(','), text.rfind('.')) {
        (Some(comma), Some(dot)) => {
            let (group, decimal) = if comma > dot { ('.', ',') } else { (',', '.') };
            let (whole, fraction) = text.split_once(decimal)?;
            if !is_grouped(whole, group) || fraction.contains(group) {
                return None;
            }
            format!("{}.{fraction}", without_separators(whole, group))
        }
        (None, None) => text,
        (comma, _) => {
            let separator = if comma.is_some() { ',' } else { '.' };
            let several = text.matches(separator).count() > 1;
            if several || integral && is_grouped(&text, separator) {
                if !is_grouped(&text, separator) {
                    return None;
                }
                without_separators(&text, separator)
            } else {
                text.replace(',', ".")
            }
        }
    };
    normalized.parse().ok().filter(|v: &f64| v.is_finite())
}

/// [`DragValue`] in der Schreibweise der gewählten Sprache.
pub fn drag<Num: emath::Numeric>(value: &mut Num) -> DragValue<'_> {
    DragValue::new(value)
        .custom_formatter(|v, decimals| emath::format_with_decimals_in_range(v, decimals).replace('.', tr!(",", ".")))
        .custom_parser(|text| parse(text, Num::INTEGRAL))
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{self, Event, Key};

    #[test]
    fn decimal_comma_and_grouped_numbers_are_understood() {
        for (text, expected) in [
            ("0,5", Some(0.5)),
            ("0.5", Some(0.5)),
            ("−1,25e3", Some(-1250.0)),
            ("1.234,5", Some(1234.5)),
            ("1,234.5", Some(1234.5)),
            ("1.000.000", Some(1e6)),
            ("1 000", Some(1000.0)),
            ("1.000", Some(1.0)),
            ("0.125", Some(0.125)),
            ("1,2,3", None),
            ("1.2,3.4", None),
            ("inf", None),
            ("abc", None),
        ] {
            assert_eq!(parse(text, false), expected, "{text}");
        }
        assert_eq!(parse("1.000", true), Some(1000.0));
        assert_eq!(parse("100000", true), Some(1e5));
    }

    #[test]
    fn typed_comma_changes_the_field() {
        let ctx = egui::Context::default();
        let mut value = 7.0f64;
        for frame in 0..6 {
            let mut input = egui::RawInput::default();
            match frame {
                2 => input.events.push(Event::Key {
                    key: Key::A,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::COMMAND,
                }),
                3 => input.events.push(Event::Text("0,5".into())),
                _ => {}
            }
            let mut output = ctx.run_ui(input, |ui| {
                let response = ui.add(drag(&mut value));
                if frame == 0 {
                    response.request_focus();
                }
            });
            output.textures_delta.clear();
        }
        assert_eq!(value, 0.5);
    }
}
