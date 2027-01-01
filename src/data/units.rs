//! Einheiten-Behandlung.
//!
//! Kernproblem der alten Python-Version: Die Zeitachse einer IMC-Datei steht in der
//! Einheit des Messgeräts (z. B. `dx = 0.1` mit Einheit `ms`). Wurde das als Sekunden
//! interpretiert oder ganz ignoriert (feste 1000 Hz), waren alle Frequenzen, Zeiten und
//! Driftwerte um Faktor 1000 falsch. Hier wird jede Zeiteinheit explizit in Sekunden
//! umgerechnet.

/// Faktor, mit dem ein Wert in `unit` multipliziert werden muss, um Sekunden zu erhalten.
/// `None`, wenn die Einheit keine Zeiteinheit ist (z. B. `Hz` bei Spektren).
pub fn time_unit_to_seconds(unit: &str) -> Option<f64> {
    let u = normalize_token(unit);
    // Single capitals are other SI symbols: henry, siemens, electric displacement.
    if matches!(strip_brackets(unit), "H" | "S" | "D") {
        return None;
    }
    let f = match u.as_str() {
        "s" | "sec" | "sek" | "second" | "seconds" | "sekunde" | "sekunden" => 1.0,
        "ms" | "msec" | "msek" | "millisecond" | "milliseconds" | "millisekunde" | "millisekunden" => 1e-3,
        "us" | "µs" | "μs" | "usec" | "µsec" | "μsec" | "microsecond" | "microseconds" | "mikrosekunde" | "mikrosekunden" => 1e-6,
        "ns" | "nsec" | "nanosecond" | "nanoseconds" | "nanosekunde" | "nanosekunden" => 1e-9,
        "min" | "minute" | "minutes" | "minuten" => 60.0,
        "h" | "hr" | "hour" | "hours" | "std" | "stunde" | "stunden" => 3600.0,
        "d" | "day" | "days" | "tag" | "tage" => 86400.0,
        _ => return None,
    };
    Some(f)
}

/// Erkennt eine Zeiteinheit in einem Spaltenkopf wie `Zeit [ms]`, `t_ms`, `time (s)`.
pub fn detect_time_unit_in_header(header: &str) -> Option<(String, f64)> {
    // Eine zusammengesetzte Einheit wie [m/s] darf nicht über ihr Ende
    // "/s]" als Zeitangabe erkannt werden.
    let header = header.trim();
    for (open, close) in [('[', ']'), ('(', ')'), ('{', '}')] {
        if let (Some(a), Some(b)) = (header.rfind(open), header.rfind(close))
            && b > a
        {
            let inner = &header[a + open.len_utf8()..b];
            if let Some(f) = time_unit_to_seconds(inner) {
                return Some((inner.trim().to_string(), f));
            }
            if header.ends_with(close) {
                return None;
            }
        }
    }
    // 2) Suffix nach Trennzeichen: t_ms, time-us, Zeit/s
    for sep in ['_', '-', '/', ' ', '.'] {
        if let Some(pos) = header.rfind(sep) {
            if sep == '/' && !is_time_name(header[..pos].trim()) {
                continue;
            }
            let tail = &header[pos + sep.len_utf8()..];
            if let Some(f) = time_unit_to_seconds(tail) {
                return Some((tail.trim().to_string(), f));
            }
        }
    }
    None
}

/// Prüft, ob ein Spaltenkopf wie eine Zeitachse aussieht.
pub fn looks_like_time_header(header: &str) -> bool {
    // Beim eigenen Tabellenexport lautet die Achse "<Kanal>: X [s]".
    let header = header.rsplit_once(": ").map_or(header, |(_, suffix)| suffix);
    let base = header.trim().split(['[', '(', '{', '_', '-', '.', ' ', '/']).next().unwrap_or("");
    is_time_name(base)
}

pub(super) fn is_time_name(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "t" | "time" | "zeit" | "timestamp" | "zeitstempel" | "x" | "sec" | "s"
    )
}

/// Bekannte physikalische Basiseinheiten, bei denen SI-Präfixe sicher interpretiert
/// werden können. `g` ist absichtlich nicht enthalten (Gramm oder Erdbeschleunigung?).
const PREFIXABLE_BASES: &[&str] = &[
    "V", "A", "W", "N", "Pa", "Hz", "m", "Ohm", "Ω", "F", "Nm", "m/s", "m/s²", "m/s^2", "m/s2", "bar", "J", "C",
];

/// Liefert `(Faktor, Basiseinheit)` für Einheiten mit SI-Präfix, z. B. `mV -> (1e-3, V)`.
/// Nur für Einheiten in [`PREFIXABLE_BASES`]; sonst `None`.
pub fn si_prefix_split(unit: &str) -> Option<(f64, String)> {
    let u = unit.trim();
    if u.is_empty() {
        return None;
    }
    if PREFIXABLE_BASES.contains(&u) {
        return Some((1.0, u.to_string()));
    }
    let prefixes: [(&str, f64); 9] = [
        ("p", 1e-12),
        ("n", 1e-9),
        ("µ", 1e-6),
        ("μ", 1e-6),
        ("u", 1e-6),
        ("m", 1e-3),
        ("k", 1e3),
        ("M", 1e6),
        ("G", 1e9),
    ];
    for (p, f) in prefixes {
        if let Some(rest) = u.strip_prefix(p)
            && PREFIXABLE_BASES.contains(&rest)
        {
            return Some((f, rest.to_string()));
        }
    }
    None
}

/// Kleinbuchstaben, Leerzeichen entfernt, Klammern entfernt.
fn normalize_token(s: &str) -> String {
    strip_brackets(s).to_lowercase()
}

fn strip_brackets(s: &str) -> &str {
    s.trim().trim_matches(|c| matches!(c, '[' | ']' | '(' | ')' | '{' | '}')).trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_units() {
        assert_eq!(time_unit_to_seconds("s"), Some(1.0));
        assert_eq!(time_unit_to_seconds(" ms "), Some(1e-3));
        assert_eq!(time_unit_to_seconds("µs"), Some(1e-6));
        assert_eq!(time_unit_to_seconds("Hz"), None);
    }

    #[test]
    fn single_capital_symbols_are_not_time_units() {
        for unit in ["H", "S", "D", "[H]"] {
            assert_eq!(time_unit_to_seconds(unit), None, "{unit}");
        }
        for (unit, factor) in [("h", 3600.0), ("s", 1.0), ("d", 86_400.0), ("Min", 60.0), ("MS", 1e-3)] {
            assert_eq!(time_unit_to_seconds(unit), Some(factor), "{unit}");
        }
        assert_eq!(detect_time_unit_in_header("X [S]"), None);
    }

    #[test]
    fn header_detection() {
        assert_eq!(detect_time_unit_in_header("Zeit [ms]").unwrap().1, 1e-3);
        assert_eq!(detect_time_unit_in_header("t_us").unwrap().1, 1e-6);
        assert_eq!(detect_time_unit_in_header("time (s)").unwrap().1, 1.0);
        assert!(detect_time_unit_in_header("Kraft [N]").is_none());
        assert!(looks_like_time_header("Zeit [ms]"));
        assert!(looks_like_time_header("t"));
        assert!(!looks_like_time_header("xl"));
    }

    #[test]
    fn time_headers_accept_suffixes_but_not_compound_units() {
        for header in ["time-us", "Zeit.µs", "t {μs}", "time/microseconds"] {
            assert!(looks_like_time_header(header), "{header}");
            assert_eq!(detect_time_unit_in_header(header).unwrap().1, 1e-6);
        }
        for header in ["X [m/s]", "X (mm/s)", "time [1/s]", "X m/s"] {
            assert_eq!(detect_time_unit_in_header(header), None, "{header}");
        }
    }

    #[test]
    fn time_unit_suffix_uses_original_unicode_byte_offsets() {
        for header in ["Ω_ms", "Ω_ms", "İ [ms]", "İ_ms", "K_ms"] {
            assert_eq!(detect_time_unit_in_header(header), Some(("ms".into(), 1e-3)));
        }
    }

    #[test]
    fn prefixes() {
        assert_eq!(si_prefix_split("mV"), Some((1e-3, "V".into())));
        assert_eq!(si_prefix_split("V"), Some((1.0, "V".into())));
        assert_eq!(si_prefix_split("kN"), Some((1e3, "N".into())));
        assert_eq!(si_prefix_split("mbar"), Some((1e-3, "bar".into())));
        assert_eq!(si_prefix_split("g"), None);
    }
}
