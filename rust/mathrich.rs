//! Inline math protection and LaTeX-to-rich-Unicode conversion.
//!
//! Faithful port of `src/paperforge_trans/mathrich.py`: inline math segments
//! are replaced with `⟦MATHn⟧` placeholders before translation and restored
//! afterwards as rendered rich Unicode text (`<sup>`/`<sub>` tags + symbols).

use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

fn placeholder_re() -> &'static Regex {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        // Strictly disjoint from academic numeric citations (`[1]`, `[2]`, `[10]`):
        // - Unicode mathematical brackets `⟦...⟧` / `⟨...⟩` accept `MATHn`, `PFMATHn`, or bare `n`.
        // - ASCII `[...]` ONLY matches when an explicit `MATH` / `PFMATH` namespace prefix is present.
        Regex::new(r"(?i)(?:[⟦⟨]\s*(?:(?:PF)?MATH)?\s*(\d+)\s*[⟧⟩]|\[\s*(?:PF)?MATH\s*(\d+)\s*\])")
            .expect("placeholder regex")
    });
    &RE
}

fn greek(cmd: &str) -> Option<&'static str> {
    Some(match cmd {
        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "epsilon" => "ε",
        "varepsilon" => "ε",
        "zeta" => "ζ",
        "eta" => "η",
        "theta" => "θ",
        "vartheta" => "ϑ",
        "iota" => "ι",
        "kappa" => "κ",
        "lambda" => "λ",
        "mu" => "μ",
        "nu" => "ν",
        "xi" => "ξ",
        "pi" => "π",
        "varpi" => "ϖ",
        "rho" => "ρ",
        "varrho" => "ϱ",
        "sigma" => "σ",
        "varsigma" => "ς",
        "tau" => "τ",
        "upsilon" => "υ",
        "phi" => "φ",
        "varphi" => "ϕ",
        "chi" => "χ",
        "psi" => "ψ",
        "omega" => "ω",
        "Gamma" => "Γ",
        "Delta" => "Δ",
        "Theta" => "Θ",
        "Lambda" => "Λ",
        "Xi" => "Ξ",
        "Pi" => "Π",
        "Sigma" => "Σ",
        "Upsilon" => "Υ",
        "Phi" => "Φ",
        "Psi" => "Ψ",
        "Omega" => "Ω",
        _ => return None,
    })
}

fn symbol(cmd: &str) -> Option<&'static str> {
    Some(match cmd {
        "cdot" => "·",
        "times" => "×",
        "div" => "÷",
        "pm" => "±",
        "mp" => "∓",
        "leq" => "≤",
        "le" => "≤",
        "geq" => "≥",
        "ge" => "≥",
        "neq" => "≠",
        "ne" => "≠",
        "approx" => "≈",
        "sim" => "∼",
        "simeq" => "≃",
        "propto" => "∝",
        "infty" => "∞",
        "sum" => "∑",
        "prod" => "∏",
        "int" => "∫",
        "partial" => "∂",
        "nabla" => "∇",
        "in" => "∈",
        "notin" => "∉",
        "subset" => "⊂",
        "subseteq" => "⊆",
        "supset" => "⊃",
        "supseteq" => "⊇",
        "cup" => "∪",
        "cap" => "∩",
        "emptyset" => "∅",
        "varnothing" => "∅",
        "to" => "→",
        "rightarrow" => "→",
        "leftarrow" => "←",
        "leftrightarrow" => "↔",
        "Rightarrow" => "⇒",
        "Leftarrow" => "⇐",
        "Leftrightarrow" => "⇔",
        "lfloor" => "⌊",
        "rfloor" => "⌋",
        "langle" => "⟨",
        "rangle" => "⟩",
        "ldots" => "…",
        "dots" => "…",
        "cdots" => "⋯",
        "vdots" => "⋮",
        "ddots" => "⋱",
        "bullet" => "•",
        "circ" => "∘",
        "ast" => "*",
        "star" => "⋆",
        "perp" => "⊥",
        "parallel" => "∥",
        "mid" => "|",
        "vert" => "|",
        "lvert" => "|",
        "rvert" => "|",
        "lVert" => "‖",
        "rVert" => "‖",
        "angle" => "∠",
        "triangle" => "△",
        "prime" => "′",
        "ell" => "ℓ",
        "hbar" => "ℏ",
        "Re" => "ℜ",
        "Im" => "ℑ",
        "aleph" => "ℵ",
        "top" => "⊤",
        "bot" => "⊥",
        "colon" => ":",
        "dagger" => "†",
        "ddagger" => "‡",
        "ddag" => "‡",
        "dag" => "†",
        _ => return None,
    })
}

fn is_function(cmd: &str) -> bool {
    matches!(
        cmd,
        "max"
            | "min"
            | "log"
            | "ln"
            | "exp"
            | "sin"
            | "cos"
            | "tan"
            | "sinh"
            | "cosh"
            | "tanh"
            | "softmax"
            | "SoftMax"
            | "arg"
            | "det"
            | "dim"
            | "lim"
            | "sup"
            | "inf"
            | "ker"
            | "deg"
            | "gcd"
            | "lcm"
            | "Pr"
            | "mod"
            | "bmod"
            | "pmod"
    )
}

fn is_style_command(cmd: &str) -> bool {
    matches!(
        cmd,
        "mathrm"
            | "mathbf"
            | "mathit"
            | "mathsf"
            | "mathtt"
            | "mathcal"
            | "mathbb"
            | "text"
            | "textrm"
            | "textbf"
            | "textit"
            | "operatorname"
            | "boldsymbol"
    )
}

fn accent(cmd: &str) -> Option<char> {
    Some(match cmd {
        "hat" | "widehat" => '\u{302}',
        "tilde" => '\u{303}',
        "bar" | "overline" => '\u{304}',
        "vec" => '\u{20d7}',
        "dot" => '\u{307}',
        "ddot" => '\u{308}',
        _ => return None,
    })
}

fn blackboard(ch: char) -> Option<char> {
    Some(match ch {
        'R' => 'ℝ',
        'N' => 'ℕ',
        'Z' => 'ℤ',
        'Q' => 'ℚ',
        'C' => 'ℂ',
        _ => return None,
    })
}

fn sub_map(ch: char) -> Option<char> {
    Some(match ch {
        '0' => '₀',
        '1' => '₁',
        '2' => '₂',
        '3' => '₃',
        '4' => '₄',
        '5' => '₅',
        '6' => '₆',
        '7' => '₇',
        '8' => '₈',
        '9' => '₉',
        '+' => '₊',
        '-' => '₋',
        '−' => '₋',
        '=' => '₌',
        '(' => '₍',
        ')' => '₎',
        'a' => 'ₐ',
        'e' => 'ₑ',
        'h' => 'ₕ',
        'i' => 'ᵢ',
        'j' => 'ⱼ',
        'k' => 'ₖ',
        'l' => 'ₗ',
        'm' => 'ₘ',
        'n' => 'ₙ',
        'o' => 'ₒ',
        'p' => 'ₚ',
        'r' => 'ᵣ',
        's' => 'ₛ',
        't' => 'ₜ',
        'u' => 'ᵤ',
        'v' => 'ᵥ',
        'x' => 'ₓ',
        _ => return None,
    })
}

fn sup_map(ch: char) -> Option<char> {
    Some(match ch {
        '0' => '⁰',
        '1' => '¹',
        '2' => '²',
        '3' => '³',
        '4' => '⁴',
        '5' => '⁵',
        '6' => '⁶',
        '7' => '⁷',
        '8' => '⁸',
        '9' => '⁹',
        '+' => '⁺',
        '-' => '⁻',
        '−' => '⁻',
        '=' => '⁼',
        '(' => '⁽',
        ')' => '⁾',
        'n' => 'ⁿ',
        'i' => 'ⁱ',
        'T' => 'ᵀ',
        'a' => 'ᵃ',
        'b' => 'ᵇ',
        'c' => 'ᶜ',
        'd' => 'ᵈ',
        'e' => 'ᵉ',
        'k' => 'ᵏ',
        'm' => 'ᵐ',
        'x' => 'ˣ',
        'y' => 'ʸ',
        _ => return None,
    })
}

fn looks_like_currency_pair(chars: &[char], open_idx: usize, close_idx: usize) -> bool {
    let body = &chars[open_idx + 1..close_idx];
    let Some(&first) = body.first() else {
        return false;
    };
    if !first.is_ascii_digit() {
        return false;
    }
    let next_is_digit = close_idx + 1 < chars.len() && chars[close_idx + 1].is_ascii_digit();
    if !next_is_digit {
        return false;
    }
    !body
        .iter()
        .any(|c| matches!(c, '\\' | '^' | '_' | '=' | '<' | '>'))
}

/// Look for a math segment starting at `i` (char index). Returns
/// `(content_start, content_end, segment_end)`. Mirrors the Python regex
/// `$$..$$ | $..$ | \(..\) | \[..\]` with DOTALL, non-greedy bodies and
/// backslash lookbehinds (Rust's `regex` has no lookbehind).
fn math_at(chars: &[char], i: usize) -> Option<(usize, usize, usize)> {
    let n = chars.len();
    if chars[i] == '\\' && i + 1 < n && (chars[i + 1] == '(' || chars[i + 1] == '[') {
        let close = if chars[i + 1] == '(' { ')' } else { ']' };
        let mut j = i + 3; // body .+? is at least one char
        while j + 1 < n {
            if chars[j] == '\\' && chars[j + 1] == close {
                return Some((i + 2, j, j + 2));
            }
            j += 1;
        }
        return None;
    }
    if chars[i] == '$' && (i == 0 || chars[i - 1] != '\\') {
        if i + 1 < n && chars[i + 1] == '$' {
            let mut j = i + 3;
            while j + 1 < n {
                if chars[j] == '$' && chars[j + 1] == '$' && chars[j - 1] != '\\' {
                    return Some((i + 2, j, j + 2));
                }
                j += 1;
            }
        }
        let mut j = i + 2;
        while j < n {
            if chars[j] == '$' && chars[j - 1] != '\\' {
                if looks_like_currency_pair(chars, i, j) {
                    return None;
                }
                return Some((i + 1, j, j + 1));
            }
            j += 1;
        }
    }
    None
}

fn is_pure_script(rich: &str) -> bool {
    (rich.starts_with("<sup>") && rich.ends_with("</sup>"))
        || (rich.starts_with("<sub>") && rich.ends_with("</sub>"))
}

/// Replace inline math segments with stable placeholders.
pub fn protect_math(text: &str) -> (String, Vec<String>) {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens: Vec<String> = Vec::new();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if let Some((start, end, seg_end)) = math_at(&chars, i) {
            let raw: String = chars[start..end].iter().collect();
            let rich = latex_to_rich(&raw);
            // Pure script markers like ^{*}/^{1-4}/^4 are citation/footnote
            // superscripts; sending literal <sup> tags preserves them much more
            // reliably than an opaque placeholder (small models drop/renumber them).
            if is_pure_script(&rich) {
                out.push_str(&rich);
            } else {
                tokens.push(raw);
                out.push_str(&format!("⟦MATH{}⟧", tokens.len() - 1));
            }
            i = seg_end;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    (out, tokens)
}

/// Restore placeholders, recovering from models that renumber them.
pub fn restore_math_with_count(text: &str, tokens: &[String]) -> (String, usize) {
    if tokens.is_empty() {
        return (text.to_string(), 0);
    }
    let rendered: Vec<String> = tokens.iter().map(|t| latex_to_rich(t)).collect();
    let mut used: HashSet<usize> = HashSet::new();
    let out = placeholder_re().replace_all(text, |caps: &regex::Captures<'_>| {
        let idx: usize = caps
            .get(1)
            .or_else(|| caps.get(2))
            .and_then(|m| m.as_str().parse().ok())
            .unwrap_or(usize::MAX);
        if idx < rendered.len() && !used.contains(&idx) {
            used.insert(idx);
            return rendered[idx].clone();
        }
        for (candidate, item) in rendered.iter().enumerate() {
            if !used.contains(&candidate) {
                used.insert(candidate);
                return item.clone();
            }
        }
        String::new()
    });
    let count = used.len();
    (out.into_owned(), count)
}

/// Restore placeholders as rendered rich Unicode math.
pub fn restore_math(text: &str, tokens: &[String]) -> (String, usize) {
    restore_math_with_count(text, tokens)
}

fn read_group(source: &[char], pos: usize) -> (Vec<char>, usize) {
    let n = source.len();
    let mut pos = pos;
    while pos < n && source[pos].is_whitespace() {
        pos += 1;
    }
    if pos >= n {
        return (Vec::new(), pos);
    }
    if source[pos] != '{' {
        if source[pos] == '\\' {
            let mut j = pos + 1;
            if j < n && source[j].is_alphabetic() {
                while j < n && source[j].is_alphabetic() {
                    j += 1;
                }
            } else {
                j = (j + 1).min(n);
            }
            return (source[pos..j].to_vec(), j);
        }
        return (vec![source[pos]], pos + 1);
    }
    let mut depth = 0usize;
    let start = pos + 1;
    let mut i = pos;
    while i < n {
        match source[i] {
            '\\' => {
                i += 2;
                continue;
            }
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return (source[start..i].to_vec(), i + 1);
                }
            }
            _ => {}
        }
        i += 1;
    }
    (source[start..].to_vec(), n)
}

fn strip_tags(text: &str) -> String {
    text.replace("</sup>", "")
        .replace("<sup>", "")
        .replace("</sub>", "")
        .replace("<sub>", "")
}

fn to_sup_unicode(text: &str) -> String {
    strip_tags(text)
        .chars()
        .map(|ch| sup_map(ch).unwrap_or(ch))
        .collect()
}

fn to_sub_unicode(text: &str) -> String {
    strip_tags(text)
        .chars()
        .map(|ch| sub_map(ch).unwrap_or(ch))
        .collect()
}

fn parse_str(source: &str, in_sup: bool, in_sub: bool) -> String {
    let chars: Vec<char> = source.chars().collect();
    parse_chars(&chars, in_sup, in_sub)
}

fn parse_chars(source: &[char], in_sup: bool, in_sub: bool) -> String {
    let n = source.len();
    let mut out: Vec<char> = Vec::new();
    let mut i = 0;
    while i < n {
        let ch = source[i];
        if ch == '\\' {
            i += 1;
            if i >= n {
                break;
            }
            if source[i].is_alphabetic() {
                let start = i;
                while i < n && source[i].is_alphabetic() {
                    i += 1;
                }
                let cmd: String = source[start..i].iter().collect();
                if matches!(
                    cmd.as_str(),
                    "left" | "right" | "big" | "Big" | "bigg" | "Bigg"
                ) {
                    if i < n && source[i] == '.' {
                        i += 1;
                    }
                    continue;
                }
                if matches!(cmd.as_str(), "frac" | "dfrac" | "tfrac") {
                    let (num, next) = read_group(source, i);
                    i = next;
                    let (den, next) = read_group(source, i);
                    i = next;
                    out.extend(parse_chars(&num, in_sup, in_sub).chars());
                    out.push('/');
                    out.extend(parse_chars(&den, in_sup, in_sub).chars());
                    continue;
                }
                if cmd == "sqrt" {
                    while i < n && source[i].is_whitespace() {
                        i += 1;
                    }
                    let mut index = String::new();
                    if i < n && source[i] == '[' {
                        if let Some(end) = (i + 1..n).find(|&k| source[k] == ']') {
                            let inner: String = source[i + 1..end].iter().collect();
                            index = parse_str(&inner, in_sup, in_sub);
                            i = end + 1;
                        }
                    }
                    let (arg, next) = read_group(source, i);
                    i = next;
                    let arg_r = parse_chars(&arg, in_sup, in_sub);
                    let root = if index.is_empty() {
                        "√".to_string()
                    } else {
                        format!("{index}√")
                    };
                    let plain = strip_tags(&arg_r);
                    if plain.chars().any(|c| {
                        c.is_whitespace()
                            || matches!(c, '+' | '-' | '−' | '*' | '/' | '×' | '÷' | '±')
                    }) {
                        out.extend(format!("{root}({arg_r})").chars());
                    } else {
                        out.extend(format!("{root}{arg_r}").chars());
                    }
                    continue;
                }
                if is_style_command(&cmd) {
                    let (arg, next) = read_group(source, i);
                    i = next;
                    if cmd == "mathbb" {
                        let mapped: String = arg
                            .iter()
                            .collect::<String>()
                            .trim()
                            .chars()
                            .map(|c| blackboard(c).unwrap_or(c))
                            .collect();
                        out.extend(parse_str(&mapped, in_sup, in_sub).chars());
                    } else {
                        out.extend(parse_chars(&arg, in_sup, in_sub).chars());
                    }
                    continue;
                }
                if let Some(mark) = accent(&cmd) {
                    let (arg, next) = read_group(source, i);
                    i = next;
                    out.extend(parse_chars(&arg, in_sup, in_sub).chars());
                    out.push(mark);
                    continue;
                }
                if matches!(cmd.as_str(), "begin" | "end") {
                    let (_, next) = read_group(source, i);
                    i = next;
                    continue;
                }
                if matches!(cmd.as_str(), "quad" | "qquad" | "enspace" | "thinspace") {
                    out.push(' ');
                    continue;
                }
                if let Some(g) = greek(&cmd) {
                    out.extend(g.chars());
                    continue;
                }
                if let Some(s) = symbol(&cmd) {
                    out.extend(s.chars());
                    continue;
                }
                if is_function(&cmd) {
                    out.extend(cmd.chars());
                    continue;
                }
                // Unknown control sequence: keep its name as plain text.
                out.extend(cmd.chars());
                continue;
            }
            // Single-character escaped symbol.
            let esc = source[i];
            i += 1;
            match esc {
                ' ' | ';' | ',' | ':' => out.push(' '),
                '!' => {}
                '\\' => out.push(' '),
                _ => out.push(esc),
            }
            continue;
        }
        if ch == '^' || ch == '_' {
            let marker = ch;
            i += 1;
            let (arg, next) = read_group(source, i);
            i = next;
            if marker == '^' {
                if in_sup || in_sub {
                    out.extend(to_sup_unicode(&parse_chars(&arg, true, true)).chars());
                } else {
                    out.extend(format!("<sup>{}</sup>", parse_chars(&arg, true, false)).chars());
                }
            } else if in_sup || in_sub {
                out.extend(to_sub_unicode(&parse_chars(&arg, true, true)).chars());
            } else {
                out.extend(format!("<sub>{}</sub>", parse_chars(&arg, false, true)).chars());
            }
            continue;
        }
        if ch == '{' {
            let (group, next) = read_group(source, i);
            i = next;
            out.extend(parse_chars(&group, in_sup, in_sub).chars());
            continue;
        }
        match ch {
            '}' | '&' | '$' => {
                i += 1;
            }
            '~' => {
                out.push(' ');
                i += 1;
            }
            '\r' | '\n' | '\t' => {
                out.push(' ');
                i += 1;
            }
            _ => {
                out.push(ch);
                i += 1;
            }
        }
    }
    out.into_iter().collect()
}

/// (base, combining mark) -> precomposed char. ponytail: covers only ASCII
/// bases with the diacritics `_ACCENTS` emits; `\u{20d7}` (`\vec`) has no
/// precomposed Latin code point in Unicode so it stays combining (`base + ⃗`).
fn compose_pair(base: char, mark: char) -> Option<char> {
    Some(match (base, mark) {
        ('a', '\u{302}') => '\u{e2}',
        ('c', '\u{302}') => '\u{109}',
        ('e', '\u{302}') => '\u{ea}',
        ('g', '\u{302}') => '\u{11d}',
        ('h', '\u{302}') => '\u{125}',
        ('i', '\u{302}') => '\u{ee}',
        ('j', '\u{302}') => '\u{135}',
        ('o', '\u{302}') => '\u{f4}',
        ('s', '\u{302}') => '\u{15d}',
        ('u', '\u{302}') => '\u{fb}',
        ('w', '\u{302}') => '\u{175}',
        ('y', '\u{302}') => '\u{177}',
        ('z', '\u{302}') => '\u{1e91}',
        ('A', '\u{302}') => '\u{c2}',
        ('C', '\u{302}') => '\u{108}',
        ('E', '\u{302}') => '\u{ca}',
        ('G', '\u{302}') => '\u{11c}',
        ('H', '\u{302}') => '\u{124}',
        ('I', '\u{302}') => '\u{ce}',
        ('J', '\u{302}') => '\u{134}',
        ('O', '\u{302}') => '\u{d4}',
        ('S', '\u{302}') => '\u{15c}',
        ('U', '\u{302}') => '\u{db}',
        ('W', '\u{302}') => '\u{174}',
        ('Y', '\u{302}') => '\u{176}',
        ('Z', '\u{302}') => '\u{1e90}',
        ('a', '\u{303}') => '\u{e3}',
        ('e', '\u{303}') => '\u{1ebd}',
        ('i', '\u{303}') => '\u{129}',
        ('n', '\u{303}') => '\u{f1}',
        ('o', '\u{303}') => '\u{f5}',
        ('u', '\u{303}') => '\u{169}',
        ('v', '\u{303}') => '\u{1e7d}',
        ('y', '\u{303}') => '\u{1ef9}',
        ('A', '\u{303}') => '\u{c3}',
        ('E', '\u{303}') => '\u{1ebc}',
        ('I', '\u{303}') => '\u{128}',
        ('N', '\u{303}') => '\u{d1}',
        ('O', '\u{303}') => '\u{d5}',
        ('U', '\u{303}') => '\u{168}',
        ('V', '\u{303}') => '\u{1e7c}',
        ('Y', '\u{303}') => '\u{1ef8}',
        ('a', '\u{304}') => '\u{101}',
        ('e', '\u{304}') => '\u{113}',
        ('g', '\u{304}') => '\u{1e21}',
        ('i', '\u{304}') => '\u{12b}',
        ('o', '\u{304}') => '\u{14d}',
        ('u', '\u{304}') => '\u{16b}',
        ('y', '\u{304}') => '\u{233}',
        ('A', '\u{304}') => '\u{100}',
        ('E', '\u{304}') => '\u{112}',
        ('G', '\u{304}') => '\u{1e20}',
        ('I', '\u{304}') => '\u{12a}',
        ('O', '\u{304}') => '\u{14c}',
        ('U', '\u{304}') => '\u{16a}',
        ('Y', '\u{304}') => '\u{232}',
        ('a', '\u{307}') => '\u{227}',
        ('b', '\u{307}') => '\u{1e03}',
        ('c', '\u{307}') => '\u{10b}',
        ('d', '\u{307}') => '\u{1e0b}',
        ('e', '\u{307}') => '\u{117}',
        ('f', '\u{307}') => '\u{1e1f}',
        ('g', '\u{307}') => '\u{121}',
        ('m', '\u{307}') => '\u{1e41}',
        ('n', '\u{307}') => '\u{1e45}',
        ('o', '\u{307}') => '\u{22f}',
        ('p', '\u{307}') => '\u{1e57}',
        ('r', '\u{307}') => '\u{1e59}',
        ('t', '\u{307}') => '\u{1e6b}',
        ('x', '\u{307}') => '\u{1e8b}',
        ('z', '\u{307}') => '\u{17c}',
        ('A', '\u{307}') => '\u{226}',
        ('B', '\u{307}') => '\u{1e02}',
        ('C', '\u{307}') => '\u{10a}',
        ('D', '\u{307}') => '\u{1e0a}',
        ('E', '\u{307}') => '\u{116}',
        ('F', '\u{307}') => '\u{1e1e}',
        ('G', '\u{307}') => '\u{120}',
        ('M', '\u{307}') => '\u{1e40}',
        ('N', '\u{307}') => '\u{1e44}',
        ('O', '\u{307}') => '\u{22e}',
        ('P', '\u{307}') => '\u{1e56}',
        ('R', '\u{307}') => '\u{1e58}',
        ('T', '\u{307}') => '\u{1e6a}',
        ('X', '\u{307}') => '\u{1e8a}',
        ('Z', '\u{307}') => '\u{17b}',
        ('a', '\u{308}') => '\u{e4}',
        ('e', '\u{308}') => '\u{eb}',
        ('h', '\u{308}') => '\u{1e27}',
        ('i', '\u{308}') => '\u{ef}',
        ('o', '\u{308}') => '\u{f6}',
        ('t', '\u{308}') => '\u{1e97}',
        ('u', '\u{308}') => '\u{fc}',
        ('x', '\u{308}') => '\u{1e8d}',
        ('y', '\u{308}') => '\u{ff}',
        ('A', '\u{308}') => '\u{c4}',
        ('E', '\u{308}') => '\u{cb}',
        ('H', '\u{308}') => '\u{1e26}',
        ('I', '\u{308}') => '\u{cf}',
        ('O', '\u{308}') => '\u{d6}',
        ('T', '\u{308}') => '\u{1e6c}',
        ('U', '\u{308}') => '\u{dc}',
        ('X', '\u{308}') => '\u{1e8c}',
        ('Y', '\u{308}') => '\u{178}',
        _ => return None,
    })
}

fn nfc_like(text: &str) -> String {
    let mut out: Vec<char> = Vec::with_capacity(text.len());
    for ch in text.chars() {
        if let Some(&last) = out.last() {
            if let Some(composed) = compose_pair(last, ch) {
                let n = out.len() - 1;
                out[n] = composed;
                continue;
            }
        }
        out.push(ch);
    }
    out.into_iter().collect()
}

/// Convert a small LaTeX math expression into rich Unicode text.
pub fn latex_to_rich(latex: &str) -> String {
    let chars: Vec<char> = latex.trim().chars().collect();
    let n = chars.len();
    let inner: &[char] = if n >= 4
        && chars[0] == '$'
        && chars[1] == '$'
        && chars[n - 2] == '$'
        && chars[n - 1] == '$'
    {
        &chars[2..n - 2]
    } else if n >= 2 && chars[0] == '$' && chars[n - 1] == '$' {
        &chars[1..n - 1]
    } else if n >= 4
        && chars[0] == '\\'
        && chars[n - 2] == '\\'
        && ((chars[1] == '(' && chars[n - 1] == ')') || (chars[1] == '[' && chars[n - 1] == ']'))
    {
        &chars[2..n - 2]
    } else {
        &chars
    };
    let rendered = parse_chars(inner, false, false);
    let rendered = nfc_like(&rendered);
    rendered.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn looks_like_inline_latex_body(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 160 {
        return false;
    }
    let has_cjk = trimmed
        .chars()
        .any(|c| ('\u{3400}'..='\u{9fff}').contains(&c));
    let has_latex_syntax = trimmed
        .chars()
        .any(|c| matches!(c, '^' | '_' | '\\' | '{' | '}'));
    if has_cjk && !has_latex_syntax {
        return false;
    }
    if has_latex_syntax {
        return true;
    }
    // Simple math comparisons / short expressions like `< 10`, `>= 3`, `n = 5`, `p < 0.05`.
    trimmed.chars().count() <= 48
        && trimmed
            .chars()
            .any(|c| matches!(c, '<' | '>' | '=' | '≤' | '≥' | '±' | '×' | '·' | '+' | '-'))
}

/// Normalize any remaining inline LaTeX math spans (`$ Fe_{3}O_{4} $`, `$ kg^{-1} $`,
/// `$ ^{1-4} $`, `\( ... \)`, `\[ ... \]`) into rich Unicode + `<sup>`/`<sub>` text
/// so raw `$` and `{}` never leak into rendered PDFs or cached translations.
pub fn normalize_inline_latex(text: &str) -> String {
    if !text.contains('$') && !text.contains("\\(") && !text.contains("\\[") {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if let Some((start, end, seg_end)) = math_at(&chars, i) {
            let raw: String = chars[start..end].iter().collect();
            if looks_like_inline_latex_body(&raw) {
                out.push_str(&latex_to_rich(&raw));
                i = seg_end;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn does_not_treat_currency_pairs_as_math() {
        let source = "The cost rose from $100 to $200, or ($100, $200, $300) and $50-$75.";
        let (protected, tokens) = protect_math(source);
        assert!(tokens.is_empty(), "unexpected math tokens: {tokens:?}");
        assert_eq!(protected, source);
        assert_eq!(normalize_inline_latex(source), source);
    }

    #[test]
    fn still_protects_inline_math_with_digits_and_spaces() {
        let source = "Use $ 4 \\times 4 $, $10^{-3}$, and $x + 1$.";
        let (protected, tokens) = protect_math(source);
        assert_eq!(tokens.len(), 3);
        assert!(protected.contains("⟦MATH0⟧"));
        assert!(protected.contains("⟦MATH2⟧"));
        assert_eq!(latex_to_rich(r"\vec{x}"), "x\u{20d7}");
    }

    #[test]
    fn numeric_citations_never_collide_with_math_placeholders() {
        // Exact Paper B (C4YCHQSE) P1 clinical cutoff + citation reproduction.
        let source = "CRP relationship [1]. Higher than normotensive subjects [2]. Defined as $ \\ge 3 $ mg/L but $ < 10 $ mg/L.";
        let (protected, tokens) = protect_math(source);
        assert!(protected.contains("[1]") && protected.contains("[2]"));
        assert!(protected.contains("⟦MATH0⟧") && protected.contains("⟦MATH1⟧"));
        assert_eq!(tokens.len(), 2);
        let translated =
            "特定关系 [1]。高于正常血压个体 [2]。文献中定义为 ⟦MATH0⟧ mg/L 但 ⟦MATH1⟧ mg/L。";
        let (restored, count) = restore_math_with_count(translated, &tokens);
        assert_eq!(count, 2);
        assert!(
            restored.contains("[1]"),
            "citation [1] overwritten: {restored}"
        );
        assert!(
            restored.contains("[2]"),
            "citation [2] overwritten: {restored}"
        );
        assert!(restored.contains("≥ 3 mg/L"), "cutoff >=3 lost: {restored}");
        assert!(
            restored.contains("< 10 mg/L"),
            "cutoff <10 lost: {restored}"
        );
        // Bracketed [MATH0] recovery still works when explicit MATH prefix is present.
        let (alt, alt_count) = restore_math_with_count("阈值 [MATH0] 且 [MATH1] [1]", &tokens);
        assert_eq!(alt_count, 2);
        assert_eq!(alt, "阈值 ≥ 3 且 < 10 [1]");
    }

    #[test]
    fn normalize_inline_latex_converts_chemical_units_and_superscripts() {
        let raw = "剂量 1 mL $ kg^{-1} $，磁性明胶/β-CD/ $ Fe_{3}O_{4} $ 水凝胶 $ ^{1-4} $。";
        let norm = normalize_inline_latex(raw);
        assert!(!norm.contains('$'), "raw $ leaked: {norm}");
        assert!(!norm.contains('{'), "raw brace leaked: {norm}");
        assert!(norm.contains("kg<sup>-1</sup>"), "got: {norm}");
        assert!(norm.contains("Fe<sub>3</sub>O<sub>4</sub>"), "got: {norm}");
        assert!(norm.contains("<sup>1-4</sup>"), "got: {norm}");
    }
}
