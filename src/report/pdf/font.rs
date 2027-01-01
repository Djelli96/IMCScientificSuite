//! Standardschrift Helvetica (PDF-Basisschrift, nicht eingebettet) mit
//! WinAnsi-Kodierung: Zeichenbreiten für den Zeilenumbruch und Umwandlung von
//! Unicode-Text in Windows-1252-Bytes.

/// Breiten Helvetica, Zeichen 32–126 (1/1000 em).
const REGULAR: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, // ' ' .. '/'
    556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556, // '0' .. '?'
    1015, 667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778, // '@' .. 'O'
    667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 278, 278, 278, 469, 556, // 'P' .. '_'
    333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556, // '`' .. 'o'
    556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584, // 'p' .. '~'
];

/// Breiten Helvetica-Bold, Zeichen 32–126.
const BOLD: [u16; 95] = [
    278, 333, 474, 556, 556, 889, 722, 238, 333, 333, 389, 584, 278, 333, 278, 278, //
    556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 333, 333, 584, 584, 584, 611, //
    975, 722, 722, 722, 722, 667, 611, 778, 722, 278, 556, 722, 611, 833, 722, 778, //
    667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 333, 278, 333, 584, 556, //
    333, 556, 611, 556, 611, 556, 333, 611, 611, 278, 278, 556, 278, 889, 611, 611, //
    611, 611, 389, 556, 333, 611, 556, 778, 556, 556, 500, 389, 280, 389, 584,
];

/// Ersetzt Zeichen außerhalb von Windows-1252 durch lesbare Umschreibungen.
pub fn sanitize(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        // CRLF ist ein Zeilenumbruch, ein einzelnes CR ebenso
        if c == '\r' {
            if chars.peek() != Some(&'\n') {
                o.push('\n');
            }
            continue;
        }
        let rep: Option<&str> = match c {
            '≤' => Some("<="),
            '≥' => Some(">="),
            '≈' => Some("~"),
            '≠' => Some("!="),
            '∞' => Some(tr!("unendl.", "inf")),
            '→' => Some("->"),
            '←' => Some("<-"),
            '↔' => Some("<->"),
            '─' | '━' | '‐' | '−' => Some("-"),
            '√' => Some(tr!("Wurzel ", "sqrt ")),
            '∑' | 'Σ' => Some(tr!("Summe ", "sum ")),
            'Δ' => Some("Delta "),
            'φ' | 'ϕ' => Some("phi"),
            'σ' => Some("sigma"),
            'λ' => Some("lambda"),
            'α' => Some("alpha"),
            'β' => Some("beta"),
            'γ' => Some("gamma"),
            'δ' => Some("delta"),
            'ε' => Some("eps"),
            'τ' => Some("tau"),
            'ω' => Some("omega"),
            'Ω' => Some("Ohm"),
            'π' => Some("pi"),
            'ρ' => Some("rho"),
            'χ' => Some("chi"),
            'η' => Some("eta"),
            'θ' => Some("theta"),
            'ν' => Some("nu"),
            'μ' => Some("µ"),
            '₀' => Some("0"),
            '₁' => Some("1"),
            '₂' => Some("2"),
            '₃' => Some("3"),
            '⁴' => Some("^4"),
            '⁻' => Some("^-"),
            '\t' => Some("    "),
            _ => None,
        };
        match rep {
            Some(r) => o.push_str(r),
            None if encodable(c) => o.push(c),
            None => o.push('?'),
        }
    }
    o
}

fn encodable(c: char) -> bool {
    let mut buf = [0u8; 4];
    let s = c.encode_utf8(&mut buf);
    let (_, _, had_errors) = encoding_rs::WINDOWS_1252.encode(s);
    !had_errors && (c as u32 >= 0x20 || c == '\n')
}

/// Text (bereits mit [`sanitize`] bereinigt) in WinAnsi-Bytes.
pub fn encode(s: &str) -> Vec<u8> {
    encoding_rs::WINDOWS_1252.encode(s).0.into_owned()
}

/// Zeichenbreite in 1/1000 em.
pub fn char_width(c: char, bold: bool) -> f64 {
    let t = if bold { &BOLD } else { &REGULAR };
    let code = c as u32;
    if (32..=126).contains(&code) {
        return t[(code - 32) as usize] as f64;
    }
    let base = |b: char| t[(b as u32 - 32) as usize] as f64;
    match c {
        'Ä' | 'À' | 'Á' | 'Â' | 'Ã' | 'Å' => base('A'),
        'Ö' | 'Ò' | 'Ó' | 'Ô' | 'Õ' => base('O'),
        'Ü' | 'Ù' | 'Ú' | 'Û' => base('U'),
        'É' | 'È' | 'Ê' | 'Ë' => base('E'),
        'ä' | 'à' | 'á' | 'â' | 'ã' | 'å' => base('a'),
        'ö' | 'ò' | 'ó' | 'ô' | 'õ' | 'ø' => base('o'),
        'ü' | 'ù' | 'ú' | 'û' => base('u'),
        'é' | 'è' | 'ê' | 'ë' => base('e'),
        'ç' => base('c'),
        'ñ' => base('n'),
        'í' | 'ì' | 'î' | 'ï' => base('i'),
        'ß' => 611.0,
        'µ' => {
            if bold {
                611.0
            } else {
                556.0
            }
        }
        '°' => 400.0,
        '²' | '³' | '¹' => 333.0,
        '±' | '×' | '÷' | '¬' => 584.0,
        '·' => 278.0,
        '–' => 556.0,
        '—' | '…' | '‰' => 1000.0,
        '•' => 350.0,
        '„' | '“' | '”' => {
            if bold {
                500.0
            } else {
                333.0
            }
        }
        '‚' | '‘' | '’' => {
            if bold {
                278.0
            } else {
                222.0
            }
        }
        '€' | '§' => 556.0,
        '¼' | '½' | '¾' => 834.0,
        '\u{a0}' => 278.0,
        _ => 556.0,
    }
}

/// Textbreite in Punkt.
pub fn text_width(s: &str, size: f64, bold: bool) -> f64 {
    s.chars().map(|c| char_width(c, bold)).sum::<f64>() * size / 1000.0
}

/// Zeilenumbruch an Leerzeichen; überlange Wörter werden hart getrennt.
pub fn wrap(s: &str, size: f64, bold: bool, max_w: f64) -> Vec<String> {
    // Rundungsfehler der Spaltenbreite dürfen keinen Umbruch auslösen
    let max_w = max_w + 1e-6;
    let mut lines = Vec::new();
    for para in s.split('\n') {
        let mut line = String::new();
        for word in para.split(' ') {
            let cand = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
            if text_width(&cand, size, bold) <= max_w {
                line = cand;
                continue;
            }
            if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
            }
            // Wort passt allein nicht → zeichenweise trennen
            let mut part = String::new();
            for ch in word.chars() {
                part.push(ch);
                if text_width(&part, size, bold) > max_w && part.chars().count() > 1 {
                    let last = part.pop().unwrap();
                    lines.push(std::mem::take(&mut part));
                    part.push(last);
                }
            }
            line = part;
        }
        lines.push(line);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_and_encoding() {
        assert_eq!(text_width("Hallo", 10.0, false), (722.0 + 556.0 + 222.0 + 222.0 + 556.0) / 100.0);
        assert_eq!(sanitize("a ≤ b, φ = 30°, Ω, ü"), "a <= b, phi = 30°, Ohm, ü");
        assert_eq!(encode("Mäß µ²"), vec![b'M', 0xE4, 0xDF, b' ', 0xB5, 0xB2]);
        let l = wrap("eins zwei drei vier fünf", 10.0, false, 50.0);
        assert!(l.len() >= 2 && l.iter().all(|x| text_width(x, 10.0, false) <= 50.0));
    }
}
