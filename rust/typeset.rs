//! Metric-driven text wrapping, CJK typography, and frame-based reflow.
//!
//! Rust port of `src/paperforge_trans/typeset.py`. Flow model:
//! - frames are ordered column segments (fixed geometry from the layout skeleton);
//! - text fills frames top-to-bottom in reading order and re-wraps when it crosses
//!   into a frame of a different width;
//! - title/abstract/captions are anchored to their own regions (shrink-to-fit);
//! - if content overflows all original frames, we first shrink globally within a
//!   bounded range (`FIT_SCALES`), then append continuation pages using the
//!   document's dominant column template.
//!
//! Widths/glyph coverage come from `printpdf::ParsedFont` (same faces embedded by
//! compose); approx metrics (CJK = 1em) are used only when a face cannot be parsed.
//! Coordinates are top-left origin, like Python.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use printpdf::ParsedFont;

use crate::models::{
    is_translatable, role_in, Frame, LayoutSkeleton, Rect, TranslationUnit, BODY_ROLES,
    CAPTION_ROLES, HEADING_ROLES,
};

pub const FIT_SCALES: [f64; 6] = [1.0, 0.97, 0.94, 0.91, 0.88, 0.85];
/// Exact Python `_SCRIPT_SCALE`.
pub const SCRIPT_SCALE: f64 = 0.64;

const OPEN_PUNCT: &str = "（《【「『“‘([{";
const CLOSE_PUNCT: &str = "，。！？；：、）》】」』”’.,;:!?)]}%";

const ANCHOR_ROLES: &[&str] = &[
    "paper_title",
    "abstract_heading",
    "abstract_body",
    "callout_box",
    "figure_caption",
    "table_caption",
    "table_cell",
    "footnote",
];
const ANCHOR_KINDS: &[&str] = &["title", "caption", "footnote", "table_cell"];

// ---------------------------------------------------------------- fonts ----

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FontSpec {
    pub path: PathBuf,
    pub index: u32,
}

impl FontSpec {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            index: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Script {
    Sup,
    Sub,
}

impl Script {
    fn scale(self) -> f64 {
        SCRIPT_SCALE
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RichRun {
    pub text: String,
    pub script: Option<Script>,
    pub font: FontSpec,
    pub bold: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Typography {
    pub body_cjk: FontSpec,
    pub heading_cjk: FontSpec,
    pub body_latin: Option<FontSpec>,
    pub heading_latin: Option<FontSpec>,
    pub fallback: Option<FontSpec>,
}

impl Typography {
    pub fn path_for(&self, style: &str, cjk: bool) -> FontSpec {
        if style == "title" || style == "heading" || style == "table_header" {
            if cjk || self.heading_latin.is_none() {
                return self.heading_cjk.clone();
            }
            return self.heading_latin.clone().unwrap();
        }
        if cjk || self.body_latin.is_none() {
            return self.body_cjk.clone();
        }
        self.body_latin.clone().unwrap()
    }

    pub fn font_paths(&self) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = Vec::new();
        for spec in [&self.body_cjk, &self.heading_cjk] {
            if !paths.contains(&spec.path) {
                paths.push(spec.path.clone());
            }
        }
        for s in [&self.body_latin, &self.heading_latin, &self.fallback]
            .into_iter()
            .flatten()
        {
            if !paths.contains(&s.path) {
                paths.push(s.path.clone());
            }
        }
        paths
    }

    fn specs(&self) -> Vec<FontSpec> {
        let mut out: Vec<FontSpec> = Vec::new();
        for s in std::iter::once(&self.body_cjk)
            .chain(std::iter::once(&self.heading_cjk))
            .chain(self.body_latin.iter())
            .chain(self.heading_latin.iter())
            .chain(self.fallback.iter())
        {
            if !out.contains(s) {
                out.push(s.clone());
            }
        }
        out
    }
}

// Global parsed-font / glyph caches (ponytail: process-global, fonts are immutable).
static FONT_CACHE: LazyLock<Mutex<HashMap<FontSpec, Option<Arc<ParsedFont>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
fn font_cache() -> &'static Mutex<HashMap<FontSpec, Option<Arc<ParsedFont>>>> {
    &FONT_CACHE
}

fn parsed_font(spec: &FontSpec) -> Option<Arc<ParsedFont>> {
    if let Some(v) = font_cache().lock().ok()?.get(spec) {
        return v.clone();
    }
    let v = std::fs::read(&spec.path).ok().and_then(|bytes| {
        let mut warnings = Vec::new();
        ParsedFont::from_bytes(&bytes, spec.index as usize, &mut warnings).map(Arc::new)
    });
    font_cache().lock().ok()?.insert(spec.clone(), v.clone());
    v
}

static GLYPH_CACHE: LazyLock<Mutex<HashMap<(FontSpec, char), bool>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
fn glyph_cache() -> &'static Mutex<HashMap<(FontSpec, char), bool>> {
    &GLYPH_CACHE
}

pub fn font_has_glyph(spec: &FontSpec, ch: char) -> bool {
    if ch.is_whitespace() {
        return true;
    }
    let key = (spec.clone(), ch);
    if let Ok(map) = glyph_cache().lock() {
        if let Some(&v) = map.get(&key) {
            return v;
        }
    }
    let supported = match parsed_font(spec) {
        Some(font) => font
            .lookup_glyph_index(ch as u32)
            .map(|gid| gid != 0)
            .unwrap_or(false),
        None => false,
    };
    if let Ok(mut map) = glyph_cache().lock() {
        map.insert(key, supported);
    }
    supported
}

fn font_for_char(ch: char, style: &str, typography: &Typography) -> FontSpec {
    let cjk = is_cjk(ch);
    let primary = typography.path_for(style, cjk);
    if font_has_glyph(&primary, ch) {
        return primary;
    }
    let alternatives: [Option<FontSpec>; 6] = [
        typography.fallback.clone(),
        Some(typography.path_for(style, !cjk)),
        Some(typography.body_cjk.clone()),
        Some(typography.heading_cjk.clone()),
        typography.body_latin.clone(),
        typography.heading_latin.clone(),
    ];
    for candidate in alternatives.iter().flatten() {
        if font_has_glyph(candidate, ch) {
            return candidate.clone();
        }
    }
    primary
}

// ------------------------------------------------------------ rich text ----

pub fn is_cjk(ch: char) -> bool {
    let code = ch as u32;
    (0x2010..=0x2027).contains(&code)
        || (0x3000..=0x303F).contains(&code)
        || (0x3040..=0x30FF).contains(&code)
        || (0x3400..=0x4DBF).contains(&code)
        || (0x4E00..=0x9FFF).contains(&code)
        || (0xAC00..=0xD7AF).contains(&code)
        || (0xF900..=0xFAFF).contains(&code)
        || (0xFF00..=0xFFEF).contains(&code)
}

fn is_open_only(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| OPEN_PUNCT.contains(c))
}

fn find_ascii_ci(haystack: &str, needle: &str, from: usize) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || haystack.len() < n.len() || from > haystack.len() - n.len() {
        return None;
    }
    (from..=haystack.len() - n.len()).find(|&i| h[i..i + n.len()].eq_ignore_ascii_case(n))
}

fn strip_stray_tags(seg: &str) -> String {
    let chars: Vec<char> = seg.chars().collect();
    let mut out = String::with_capacity(seg.len());
    let mut i = 0usize;
    while i < chars.len() {
        let mut matched = None;
        for tag in ["</sup>", "</sub>", "<sup>", "<sub>"] {
            let t: Vec<char> = tag.chars().collect();
            if i + t.len() <= chars.len()
                && chars[i..i + t.len()]
                    .iter()
                    .zip(t.iter())
                    .all(|(a, b)| a.eq_ignore_ascii_case(b))
            {
                matched = Some(t.len());
                break;
            }
        }
        if let Some(len) = matched {
            i += len;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// Returns true for CJK Unified Ideographs (Hanzi / Kanji).
pub(crate) fn is_cjk_ideograph(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2A6DF
    )
}

/// Returns true for Latin letters, digits, and inline quantitative/Greek symbols
/// that belong inside an unbreakable non-CJK token and receive 盘古之白 optical spacing
/// when adjacent to CJK ideographs.
pub(crate) fn is_latin_or_digit_core(ch: char) -> bool {
    ch.is_ascii_alphanumeric()
        || matches!(
            ch,
            '%' | '±' | '°' | 'µ' | 'μ' | 'α'..='ω' | 'Α'..='Ω'
        )
}

fn is_cjk_closing_punct(ch: char) -> bool {
    matches!(
        ch,
        '。' | '，'
            | '、'
            | '；'
            | '：'
            | '！'
            | '？'
            | '）'
            | '》'
            | '”'
            | '’'
            | '】'
            | '」'
            | '』'
    )
}

fn is_cjk_opening_punct(ch: char) -> bool {
    matches!(ch, '（' | '《' | '“' | '‘' | '【' | '「' | '『')
}

/// CLReq micro-typography pair kerning in em units:
/// - Positive (+0.18 em): 盘古之白 optical spacing between CJK ideographs and Latin/digits.
/// - Negative (-0.36 em): consecutive full-width CJK punctuation compression (挤压).
pub(crate) fn cjk_pair_kern_em(prev: char, next: char) -> f64 {
    if (is_cjk_ideograph(prev) && is_latin_or_digit_core(next))
        || (is_latin_or_digit_core(prev) && is_cjk_ideograph(next))
    {
        return 0.18;
    }
    if is_cjk_closing_punct(prev) && (is_cjk_closing_punct(next) || is_cjk_opening_punct(next)) {
        return -0.36;
    }
    if is_cjk_opening_punct(prev) && is_cjk_opening_punct(next) {
        return -0.30;
    }
    0.0
}

/// Relative stretch weight for CLReq CJK-safe justification.
/// Returns `0.0` inside Latin/digit words and across Kinsoku-prohibited boundaries so
/// English acronyms (`MERIS`, `SAIS`, `HCC`, `2025`) are NEVER pulled apart.
pub(crate) fn cjk_justify_slot_weight(prev: char, next: char) -> f64 {
    if is_latin_or_digit_core(prev) && is_latin_or_digit_core(next) {
        return 0.0;
    }
    if is_cjk_closing_punct(next)
        || matches!(next, '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '%')
    {
        return 0.0;
    }
    if is_cjk_opening_punct(prev) || matches!(prev, '(' | '[') {
        return 0.0;
    }
    if prev == ' ' {
        return 1.5;
    }
    if next == ' ' {
        return 0.0;
    }
    if is_cjk_ideograph(prev) && is_cjk_ideograph(next) {
        return 1.0;
    }
    if (is_cjk_ideograph(prev) && is_latin_or_digit_core(next))
        || (is_latin_or_digit_core(prev) && is_cjk_ideograph(next))
    {
        return 0.75;
    }
    if is_cjk_closing_punct(prev) && (is_cjk_ideograph(next) || is_latin_or_digit_core(next)) {
        return 1.2;
    }
    0.0
}

/// Collapse redundant wide ASCII spaces adjacent to CJK characters so that
/// `cjk_pair_kern_em` applies uniform 0.18 em optical spacing everywhere.
fn normalize_cjk_micro_spaces(text: &str) -> String {
    if !text.chars().any(is_cjk_ideograph) {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut in_tag = false;
    for i in 0..chars.len() {
        let ch = chars[i];
        if ch == '<' {
            in_tag = true;
            out.push(ch);
            continue;
        }
        if ch == '>' {
            in_tag = false;
            out.push(ch);
            continue;
        }
        if !in_tag && ch == ' ' && i > 0 && i + 1 < chars.len() {
            let prev = chars[i - 1];
            let next = chars[i + 1];
            let cjk_to_latin = (is_cjk_ideograph(prev)
                && (is_latin_or_digit_core(next) || next == '('))
                || ((is_latin_or_digit_core(prev) || prev == ')') && is_cjk_ideograph(next));
            let cjk_punct_space = (is_cjk_closing_punct(prev) || is_cjk_opening_punct(prev))
                && (is_cjk_ideograph(next) || is_latin_or_digit_core(next));
            if cjk_to_latin || cjk_punct_space {
                continue;
            }
        }
        out.push(ch);
    }
    out
}

/// Restore Vancouver superscript citation numbers dropped by the translation LLM
/// (e.g. `。4 在 MRI` -> `。<sup>4</sup>在 MRI`) using exact citation numbers found
/// inside `<sup>...</sup>` or bare Vancouver `.N Capital` citations in the English source.
/// Explicitly excludes decimal numbers (`3.8 V`, `P = 0.05`) by requiring a non-digit
/// character before `.`.
fn restore_dropped_citation_superscripts(source_en: &str, target_zh: &str) -> String {
    static SUP_NUM_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?i)<sup>\s*([0-9][0-9,\-–\s]{0,9})\s*</sup>").unwrap()
    });
    static EN_VANCOUVER_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"[^\d][.!?]([0-9]{1,2}(?:[-–,][0-9]{1,2})?)\s+[A-Z][a-z]").unwrap()
    });
    let mut allowed: HashSet<String> = HashSet::new();
    for cap in SUP_NUM_RE.captures_iter(source_en) {
        if let Some(m) = cap.get(1) {
            let clean = m.as_str().trim().to_string();
            if !clean.is_empty()
                && clean
                    .chars()
                    .all(|c| c.is_ascii_digit() || matches!(c, ',' | '-' | '–'))
            {
                allowed.insert(clean);
            }
        }
    }
    for cap in EN_VANCOUVER_RE.captures_iter(source_en) {
        if let Some(m) = cap.get(1) {
            allowed.insert(m.as_str().trim().to_string());
        }
    }
    if allowed.is_empty() {
        return target_zh.to_string();
    }
    // Match bare citation digit(s) immediately after non-decimal sentence punctuation
    // and followed by whitespace + CJK ideograph or uppercase acronym (never inside decimals).
    static BARE_CITE_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"([^\d][。！？.])\s*([0-9]{1,2}(?:[-–,][0-9]{1,2})?)(\s*(?:[\u4e00-\u9fff]|[A-Z]))",
        )
        .unwrap()
    });
    let mut out = String::with_capacity(target_zh.len() + 16);
    let mut last = 0usize;
    for cap in BARE_CITE_RE.captures_iter(target_zh) {
        let m = cap.get(0).unwrap();
        let punct = cap.get(1).unwrap().as_str();
        let num = cap.get(2).unwrap().as_str();
        let tail = cap.get(3).unwrap().as_str();
        out.push_str(&target_zh[last..m.start()]);
        if allowed.contains(num) {
            out.push_str(punct);
            out.push_str("<sup>");
            out.push_str(num);
            out.push_str("</sup>");
            out.push_str(tail.trim_start());
        } else {
            out.push_str(m.as_str());
        }
        last = m.end();
    }
    out.push_str(&target_zh[last..]);
    out
}

/// Automatically wrap structured abstract & caption lead-in labels in `<b>...</b>`
/// (e.g., `背景：`, `目的：`, `材料与方法：`, `结果：`, `结论：`, `图 1 |`, `注意——`)
/// to preserve original academic journal inline typographic hierarchy.
fn decorate_lead_in_bold(text: &str, style: &str, role: &str) -> String {
    let trimmed = text.trim_start();
    if trimmed.is_empty() || trimmed.starts_with("<b>") || trimmed.starts_with("<B>") {
        return text.to_string();
    }
    if role == "abstract_body" {
        // Match short leading label followed by full-width/half-width colon (`背景：`, `材料与方法：`)
        let chars: Vec<(usize, char)> = trimmed.char_indices().collect();
        for (idx, &(byte_i, ch)) in chars.iter().enumerate() {
            if idx > 12 {
                break;
            }
            if matches!(ch, '：' | ':') && idx >= 2 {
                let prefix = &trimmed[..byte_i];
                let valid_label = prefix.chars().all(|c| {
                    is_cjk_ideograph(c)
                        || c.is_ascii_alphabetic()
                        || c == ' '
                        || c == '与'
                        || c == '和'
                });
                let rest = &trimmed[byte_i + ch.len_utf8()..];
                if valid_label && !rest.trim().is_empty() {
                    let lead = &trimmed[..byte_i + ch.len_utf8()];
                    return format!("<b>{lead}</b>{rest}");
                }
                break;
            }
        }
    } else if style == "caption" || style == "footnote" || style == "body" {
        // Match `图 1 |`, `图1.`, `表 2：`, `注意——`, `注：`
        static CAP_LEAD_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r"^((?:图|表|附图|附表|Figure|Fig\.|Table)\s*[A-Za-z]?\d+[A-Za-z]?\s*[|｜.:：\-—]|(?:注意|注|说明)\s*(?:——|—|:|：))",
            )
            .unwrap()
        });
        if let Some(m) = CAP_LEAD_RE.find(trimmed) {
            let lead = m.as_str();
            let rest = &trimmed[m.end()..];
            if !rest.trim().is_empty() {
                return format!("<b>{lead}</b>{rest}");
            }
        }
    }
    text.to_string()
}

/// Split inline `<b>`, `<sup>`, `<sub>` markup into `(text, script, bold)` segments.
pub(crate) fn parse_rich_segments(text: &str) -> Vec<(String, Option<Script>, bool)> {
    let mut segments: Vec<(String, Option<Script>, bool)> = Vec::new();
    let mut pos = 0usize;
    let mut bold = false;
    loop {
        let open_sup = find_ascii_ci(text, "<sup>", pos);
        let open_sub = find_ascii_ci(text, "<sub>", pos);
        let open_b = find_ascii_ci(text, "<b>", pos);
        let close_b = find_ascii_ci(text, "</b>", pos);
        let next_tag = [
            open_sup.map(|i| (i, 0u8, 5usize)),
            open_sub.map(|i| (i, 1u8, 5usize)),
            open_b.map(|i| (i, 2u8, 3usize)),
            close_b.map(|i| (i, 3u8, 4usize)),
        ]
        .into_iter()
        .flatten()
        .min_by_key(|t| t.0);
        let Some((at, kind, tag_len)) = next_tag else {
            break;
        };
        if at > pos {
            segments.push((text[pos..at].to_string(), None, bold));
        }
        match kind {
            0 | 1 => {
                let script = if kind == 0 { Script::Sup } else { Script::Sub };
                let close_tag = if kind == 0 { "</sup>" } else { "</sub>" };
                let Some(close_at) = find_ascii_ci(text, close_tag, at + tag_len) else {
                    pos = at + tag_len;
                    continue;
                };
                let content = &text[at + tag_len..close_at];
                if !content.is_empty() {
                    segments.push((content.to_string(), Some(script), bold));
                }
                pos = close_at + close_tag.len();
            }
            2 => {
                bold = true;
                pos = at + tag_len;
            }
            3 => {
                bold = false;
                pos = at + tag_len;
            }
            _ => break,
        }
    }
    if pos < text.len() {
        segments.push((text[pos..].to_string(), None, bold));
    }
    let mut cleaned = Vec::new();
    for (seg, script, is_bold) in segments {
        let seg = if script.is_none() {
            strip_stray_tags(&seg)
        } else {
            seg
        };
        if !seg.is_empty() {
            cleaned.push((seg, script, is_bold));
        }
    }
    cleaned
}

/// Split inline `<sup>`/`<sub>` markup into (text, script) segments (Python `parse_rich_text`).
pub fn parse_rich_text(text: &str) -> Vec<(String, Option<Script>)> {
    parse_rich_segments(text)
        .into_iter()
        .map(|(seg, script, _)| (seg, script))
        .collect()
}

pub fn strip_rich_tags(text: &str) -> String {
    parse_rich_segments(text)
        .into_iter()
        .map(|(s, _, _)| s)
        .collect()
}

fn visible_last_char(text: &str) -> Option<char> {
    strip_rich_tags(text).trim_end().chars().next_back()
}
fn visible_first_char(text: &str) -> Option<char> {
    strip_rich_tags(text).trim_start().chars().next()
}

/// Split rich text into runs with per-character glyph-fallback font selection.
pub fn styled_runs(text: &str, style: &str, typography: &Typography) -> Vec<RichRun> {
    let mut runs: Vec<RichRun> = Vec::new();
    for (segment, script, is_bold) in parse_rich_segments(text) {
        let eff_style = if is_bold { "heading" } else { style };
        let mut current = String::new();
        let mut current_font: Option<FontSpec> = None;
        for ch in segment.chars() {
            let font = font_for_char(ch, eff_style, typography);
            if !current.is_empty() {
                if let Some(cf) = &current_font {
                    if *cf != font {
                        runs.push(RichRun {
                            text: std::mem::take(&mut current),
                            script,
                            font: cf.clone(),
                            bold: is_bold,
                        });
                    }
                }
            }
            current.push(ch);
            current_font = Some(font);
        }
        if !current.is_empty() {
            if let Some(font) = current_font {
                runs.push(RichRun {
                    text: current,
                    script,
                    font,
                    bold: is_bold,
                });
            }
        }
    }
    if runs.is_empty() && !text.is_empty() {
        runs.push(RichRun {
            text: strip_rich_tags(text),
            script: None,
            font: typography.path_for(style, false),
            bold: false,
        });
    }
    runs
}

// -------------------------------------------------------------- measurer ---

pub(crate) fn approx_char_em(ch: char) -> f64 {
    if ch.is_whitespace() {
        0.3
    } else if is_cjk(ch) {
        1.0
    } else if OPEN_PUNCT.contains(ch) || CLOSE_PUNCT.contains(ch) {
        0.55
    } else if ch.is_uppercase() {
        0.62
    } else {
        0.5
    }
}

struct Measurer {
    typography: Typography,
    cache: HashMap<(String, i64, String), f64>,
    /// Per-instance glyph advance cache in em units: (style_bucket, char) -> advance_em.
    /// Avoids locking the global GLYPH_CACHE mutex or cloning FontSpec/PathBuf per char.
    glyph_cache: RefCell<HashMap<(u8, char), f64>>,
    fonts: Vec<(FontSpec, Option<Arc<ParsedFont>>)>,
}

impl Measurer {
    fn new(typography: &Typography) -> Self {
        let fonts = typography
            .specs()
            .into_iter()
            .map(|spec| {
                let parsed = parsed_font(&spec);
                (spec, parsed)
            })
            .collect();
        Self {
            typography: typography.clone(),
            cache: HashMap::new(),
            glyph_cache: RefCell::new(HashMap::new()),
            fonts,
        }
    }

    fn font_entry(&self, spec: &FontSpec) -> Option<&ParsedFont> {
        self.fonts
            .iter()
            .find(|(s, _)| s == spec)
            .and_then(|(_, f)| f.as_deref())
    }

    fn resolve_char_em(&self, style: &str, ch: char) -> f64 {
        let style_bucket: u8 = if style == "title" || style == "heading" {
            1
        } else {
            0
        };
        if let Some(&adv) = self.glyph_cache.borrow().get(&(style_bucket, ch)) {
            return adv;
        }
        let cjk = is_cjk(ch);
        let primary = self.typography.path_for(style, cjk);
        let chosen_font: Option<&ParsedFont> = if ch.is_whitespace() {
            self.font_entry(&primary)
        } else {
            let has_glyph = |spec: &FontSpec| -> Option<&ParsedFont> {
                let font = self.font_entry(spec)?;
                font.lookup_glyph_index(ch as u32)
                    .filter(|&gid| gid != 0)
                    .map(|_| font)
            };
            if let Some(font) = has_glyph(&primary) {
                Some(font)
            } else {
                let other_primary = self.typography.path_for(style, !cjk);
                let alternatives: [Option<&FontSpec>; 6] = [
                    self.typography.fallback.as_ref(),
                    Some(&other_primary),
                    Some(&self.typography.body_cjk),
                    Some(&self.typography.heading_cjk),
                    self.typography.body_latin.as_ref(),
                    self.typography.heading_latin.as_ref(),
                ];
                let found = alternatives
                    .into_iter()
                    .flatten()
                    .find_map(has_glyph)
                    .or_else(|| self.font_entry(&primary));
                found
            }
        };
        let adv = match chosen_font {
            Some(font) => {
                let upem = f64::from(font.font_metrics.units_per_em.max(1));
                font.lookup_glyph_index(ch as u32)
                    .filter(|&g| g != 0)
                    .map(|gid| f64::from(font.get_horizontal_advance(gid)) / upem)
                    .unwrap_or_else(|| approx_char_em(ch))
            }
            None => approx_char_em(ch),
        };
        self.glyph_cache
            .borrow_mut()
            .insert((style_bucket, ch), adv);
        adv
    }

    fn width(&mut self, text: &str, font_size: f64, style: &str) -> f64 {
        let key = (
            text.to_string(),
            (font_size * 100.0).round() as i64,
            style.to_string(),
        );
        if let Some(&v) = self.cache.get(&key) {
            return v;
        }
        let mut total = 0.0f64;
        let mut prev_ch: Option<char> = None;
        if !text.contains('<') {
            for ch in text.chars() {
                if let Some(prev) = prev_ch {
                    total += cjk_pair_kern_em(prev, ch) * font_size;
                }
                total += self.resolve_char_em(style, ch) * font_size;
                prev_ch = Some(ch);
            }
        } else {
            for (seg, script, is_bold) in parse_rich_segments(text) {
                let scale = script.map(|s| s.scale()).unwrap_or(1.0);
                let run_fs = font_size * scale;
                let eff_style = if is_bold { "heading" } else { style };
                for ch in seg.chars() {
                    if script.is_none() {
                        if let Some(prev) = prev_ch {
                            total += cjk_pair_kern_em(prev, ch) * font_size;
                        }
                    }
                    total += self.resolve_char_em(eff_style, ch) * run_fs;
                    prev_ch = if script.is_none() { Some(ch) } else { None };
                }
            }
        }
        self.cache.insert(key, total);
        total
    }
}

// --------------------------------------------------------- font discovery --

fn windows_fonts_dir() -> PathBuf {
    let windir = std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
    PathBuf::from(windir).join("Fonts")
}

pub fn bundled_font_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let push = |p: PathBuf, dirs: &mut Vec<PathBuf>| {
        if p.is_dir() && !dirs.contains(&p) {
            dirs.push(p);
        }
    };
    if let Ok(val) = std::env::var("PAPERFORGE_TRANS_FONT_DIR") {
        for p in std::env::split_paths(&val) {
            push(p, &mut dirs);
        }
    }
    let mut bases: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            bases.push(parent.to_path_buf());
            for anc in parent.ancestors() {
                bases.push(anc.join("build").join("fonts"));
                bases.push(anc.join("fonts"));
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        for anc in cwd.ancestors() {
            bases.push(anc.join("build").join("fonts"));
            bases.push(anc.join("fonts"));
        }
    }
    for base in bases {
        push(base.join("fonts"), &mut dirs);
        push(base, &mut dirs);
    }
    dirs
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FontPreset {
    #[default]
    MediumSerif,
    EditorialSerif,
    ClassicSong,
    ModernSans,
}

impl FontPreset {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let normalized = raw.trim().to_ascii_lowercase();
        match normalized.as_str() {
            "medium_serif" | "medium-serif" | "zhongsong" => Ok(Self::MediumSerif),
            "editorial_serif" | "editorial-serif" | "noto_serif" => Ok(Self::EditorialSerif),
            "classic_song" | "classic-song" | "simsun" => Ok(Self::ClassicSong),
            "modern_sans" | "modern-sans" | "deng" | "sans" => Ok(Self::ModernSans),
            _ => Err(format!(
                "unknown font preset '{raw}'; expected one of: medium_serif (zhongsong), editorial_serif (noto_serif), classic_song (simsun), modern_sans (deng, sans)"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::MediumSerif => "medium_serif",
            Self::EditorialSerif => "editorial_serif",
            Self::ClassicSong => "classic_song",
            Self::ModernSans => "modern_sans",
        }
    }
}

impl std::fmt::Display for FontPreset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

pub fn resolve_font_preset_env() -> Result<Option<FontPreset>, String> {
    match std::env::var("PAPERFORGE_TRANS_FONT_PRESET") {
        Ok(val) => {
            let trimmed = val.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                FontPreset::parse(trimmed).map(Some)
            }
        }
        Err(_) => Ok(None),
    }
}

pub fn cached_font_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut push = |p: PathBuf| {
        if p.is_dir() && !dirs.contains(&p) {
            dirs.push(p);
        }
    };
    if let Ok(val) = std::env::var("PAPERFORGE_FONTS_DIR") {
        for p in std::env::split_paths(&val) {
            push(p);
        }
    }
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        push(PathBuf::from(home).join(".paperforge").join("fonts"));
    }
    dirs
}

fn cached_fonts(name: &str) -> Vec<PathBuf> {
    cached_font_dirs().iter().map(|d| d.join(name)).collect()
}

fn static_fonts(name: &str) -> Vec<PathBuf> {
    let mut out = cached_fonts(name);
    for p in bundled_fonts(name) {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

fn bundled_fonts(name: &str) -> Vec<PathBuf> {
    bundled_font_dirs().iter().map(|d| d.join(name)).collect()
}

fn first_existing(candidates: &[PathBuf]) -> Option<FontSpec> {
    candidates
        .iter()
        .find(|p| p.is_file())
        .map(|p| FontSpec::new(p.clone()))
}

fn push_macos_song_candidates(out: &mut Vec<PathBuf>) {
    if cfg!(target_os = "macos") {
        for p in [
            "/System/Library/Fonts/Supplemental/Songti.ttc",
            "/System/Library/Fonts/Supplemental/STSong.ttf",
            "/System/Library/Fonts/Songti.ttc",
        ] {
            out.push(PathBuf::from(p));
        }
    }
}

fn push_serif_system_fallbacks(out: &mut Vec<PathBuf>) {
    if cfg!(windows) {
        let fonts = windows_fonts_dir();
        for n in [
            "simsun.ttc",
            "simsun.ttf",
            "STSONG.TTF",
            "msyh.ttc",
            "simhei.ttf",
        ] {
            let p = fonts.join(n);
            if !out.contains(&p) {
                out.push(p);
            }
        }
    } else if cfg!(target_os = "macos") {
        out.push(PathBuf::from("/System/Library/Fonts/PingFang.ttc"));
    } else {
        for p in [
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
            "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        ] {
            let p = PathBuf::from(p);
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
}

fn push_vf_fallbacks(out: &mut Vec<PathBuf>, sans_first: bool) {
    let names = if sans_first {
        ["NotoSansSC-VF.ttf", "NotoSerifSC-VF.ttf"]
    } else {
        ["NotoSerifSC-VF.ttf", "NotoSansSC-VF.ttf"]
    };
    for name in names {
        for p in static_fonts(name) {
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
}

fn font_candidates_for(preset: FontPreset) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    match preset {
        FontPreset::MediumSerif => {
            if cfg!(windows) {
                out.push(windows_fonts_dir().join("STZHONGS.TTF"));
            }
            out.extend(static_fonts("NotoSerifSC-Medium.otf"));
            out.extend(static_fonts("NotoSerifSC-Medium.ttf"));
            push_macos_song_candidates(&mut out);
            if cfg!(all(not(windows), not(target_os = "macos"))) {
                for p in [
                    "/usr/share/fonts/opentype/noto/NotoSerifCJK-Medium.ttc",
                    "/usr/share/fonts/truetype/noto/NotoSerifCJK-Medium.ttc",
                    "/usr/share/fonts/opentype/noto/NotoSerifCJK-Regular.ttc",
                    "/usr/share/fonts/truetype/noto/NotoSerifCJK-Regular.ttc",
                ] {
                    out.push(PathBuf::from(p));
                }
            }
            out.extend(static_fonts("NotoSerifSC-Regular.otf"));
            out.extend(static_fonts("NotoSerifSC-Regular.ttf"));
            push_serif_system_fallbacks(&mut out);
            push_vf_fallbacks(&mut out, false);
        }
        FontPreset::EditorialSerif => {
            out.extend(static_fonts("NotoSerifSC-Regular.otf"));
            out.extend(static_fonts("NotoSerifSC-Regular.ttf"));
            if cfg!(windows) {
                out.push(windows_fonts_dir().join("STZHONGS.TTF"));
            }
            push_macos_song_candidates(&mut out);
            if cfg!(all(not(windows), not(target_os = "macos"))) {
                for p in [
                    "/usr/share/fonts/opentype/noto/NotoSerifCJK-Regular.ttc",
                    "/usr/share/fonts/truetype/noto/NotoSerifCJK-Regular.ttc",
                ] {
                    out.push(PathBuf::from(p));
                }
            }
            push_serif_system_fallbacks(&mut out);
            push_vf_fallbacks(&mut out, false);
        }
        FontPreset::ClassicSong => {
            if cfg!(windows) {
                let fonts = windows_fonts_dir();
                out.push(fonts.join("simsun.ttc"));
                out.push(fonts.join("simsun.ttf"));
            }
            push_macos_song_candidates(&mut out);
            if cfg!(all(not(windows), not(target_os = "macos"))) {
                for p in [
                    "/usr/share/fonts/opentype/noto/NotoSerifCJK-Regular.ttc",
                    "/usr/share/fonts/truetype/noto/NotoSerifCJK-Regular.ttc",
                ] {
                    out.push(PathBuf::from(p));
                }
            }
            out.extend(static_fonts("NotoSerifSC-Regular.otf"));
            out.extend(static_fonts("NotoSerifSC-Regular.ttf"));
            if cfg!(windows) {
                let fonts = windows_fonts_dir();
                for n in ["STZHONGS.TTF", "STSONG.TTF", "msyh.ttc", "simhei.ttf"] {
                    out.push(fonts.join(n));
                }
            } else {
                push_serif_system_fallbacks(&mut out);
            }
            push_vf_fallbacks(&mut out, false);
        }
        FontPreset::ModernSans => {
            if cfg!(windows) {
                out.push(windows_fonts_dir().join("Deng.ttf"));
            } else if cfg!(target_os = "macos") {
                out.push(PathBuf::from("/System/Library/Fonts/PingFang.ttc"));
            }
            out.extend(static_fonts("NotoSansSC-Regular.otf"));
            out.extend(static_fonts("NotoSansSC-Regular.ttf"));
            if cfg!(windows) {
                let fonts = windows_fonts_dir();
                out.push(fonts.join("msyh.ttc"));
                out.push(fonts.join("simhei.ttf"));
            } else if cfg!(target_os = "macos") {
                push_macos_song_candidates(&mut out);
            } else {
                for p in [
                    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
                    "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
                    "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
                    "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
                ] {
                    out.push(PathBuf::from(p));
                }
            }
            push_vf_fallbacks(&mut out, true);
        }
    }
    out
}

fn heading_candidates_for(preset: FontPreset) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    if cfg!(windows) {
        let fonts = windows_fonts_dir();
        let names = match preset {
            FontPreset::ModernSans => ["Dengb.ttf", "msyhbd.ttc", "simhei.ttf", "msyh.ttc"],
            _ => ["msyhbd.ttc", "simhei.ttf", "msyh.ttc", "Dengb.ttf"],
        };
        for n in names {
            out.push(fonts.join(n));
        }
    } else if cfg!(target_os = "macos") {
        for p in [
            "/System/Library/Fonts/STHeiti Medium.ttc",
            "/System/Library/Fonts/PingFang.ttc",
        ] {
            out.push(PathBuf::from(p));
        }
    } else {
        for p in [
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansCJK-Bold.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
        ] {
            out.push(PathBuf::from(p));
        }
    }
    out.extend(static_fonts("NotoSansSC-Bold.otf"));
    out.extend(static_fonts("NotoSansSC-Bold.ttf"));
    for p in static_fonts("NotoSansSC-VF.ttf") {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

fn fallback_candidates() -> Vec<PathBuf> {
    let mut out = bundled_fonts("DejaVuSans.ttf");
    if cfg!(windows) {
        let fonts = windows_fonts_dir();
        for n in ["cambria.ttc", "seguisym.ttf", "segoeui.ttf"] {
            out.push(fonts.join(n));
        }
    } else {
        for p in [
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSerif.ttf",
            "/Library/Fonts/Arial Unicode.ttf",
        ] {
            out.push(PathBuf::from(p));
        }
    }
    out
}

fn latin_candidates() -> (Option<FontSpec>, Option<FontSpec>) {
    if cfg!(windows) {
        let fonts = windows_fonts_dir();
        // Prefer Georgia (sturdier editorial strokes & wider x-height that harmonizes
        // naturally with CJK Songti) before Times New Roman.
        for (reg_name, bold_name) in [
            ("georgia.ttf", "georgiab.ttf"),
            ("times.ttf", "timesbd.ttf"),
        ] {
            let regular = fonts.join(reg_name);
            let bold = fonts.join(bold_name);
            if regular.is_file() {
                return (
                    Some(FontSpec::new(regular)),
                    bold.is_file().then(|| FontSpec::new(bold)),
                );
            }
        }
    }
    if !cfg!(windows) {
        let pick = |names: &[&str]| -> Option<FontSpec> {
            names
                .iter()
                .map(PathBuf::from)
                .find(|p| p.is_file())
                .map(FontSpec::new)
        };
        let regular = pick(&[
            "/System/Library/Fonts/Supplemental/Times New Roman.ttf",
            "/Library/Fonts/Arial.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSerif-Regular.ttf",
        ]);
        let bold = pick(&[
            "/System/Library/Fonts/Supplemental/Times New Roman Bold.ttf",
            "/Library/Fonts/Arial Bold.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSerif-Bold.ttf",
        ]);
        if regular.is_some() {
            return (regular, bold);
        }
    }
    if let Some(p) = first_existing(&bundled_fonts("DejaVuSans.ttf")) {
        return (Some(p.clone()), Some(p));
    }
    (None, None)
}

pub fn resolve_font_path(target_lang: &str, explicit: Option<&Path>) -> Result<FontSpec, String> {
    let preset = resolve_font_preset_env()?.unwrap_or_default();
    resolve_font_path_with_preset(target_lang, explicit, preset)
}

pub fn resolve_font_path_with_preset(
    target_lang: &str,
    explicit: Option<&Path>,
    preset: FontPreset,
) -> Result<FontSpec, String> {
    let _ = target_lang;
    if let Some(p) = explicit {
        if !p.is_file() {
            return Err(format!("Font file not found: {}", p.display()));
        }
        return Ok(FontSpec::new(p.to_path_buf()));
    }
    if let Ok(env) = std::env::var("PAPERFORGE_TRANS_FONT") {
        let p = PathBuf::from(env);
        if p.is_file() {
            return Ok(FontSpec::new(p));
        }
    }
    first_existing(&font_candidates_for(preset))
        .ok_or_else(|| "no CJK-capable font found (install STZHONGS/simsun/Deng/msyh on Windows, Songti/PingFang on macOS, Noto CJK on Linux, cache static Noto fonts under ~/.paperforge/fonts, or set PAPERFORGE_TRANS_FONT)".to_string())
}

pub fn resolve_typography(
    target_lang: &str,
    font_path: Option<&Path>,
) -> Result<Typography, String> {
    resolve_typography_with_preset(target_lang, font_path, None)
}

pub fn resolve_typography_with_preset(
    target_lang: &str,
    font_path: Option<&Path>,
    preset: Option<FontPreset>,
) -> Result<Typography, String> {
    let effective_preset = match preset {
        Some(p) => p,
        None => resolve_font_preset_env()?.unwrap_or_default(),
    };
    let body = resolve_font_path_with_preset(target_lang, font_path, effective_preset)?;
    let heading = if font_path.is_some() {
        body.clone()
    } else {
        first_existing(&heading_candidates_for(effective_preset)).unwrap_or_else(|| body.clone())
    };
    let (body_latin, heading_latin) = latin_candidates();
    Ok(Typography {
        body_cjk: body,
        heading_cjk: heading,
        heading_latin: heading_latin.or_else(|| body_latin.clone()),
        body_latin,
        fallback: first_existing(&fallback_candidates()),
    })
}

pub fn font_source(spec: Option<&FontSpec>) -> Option<&'static str> {
    let spec = spec?;
    if let Ok(env) = std::env::var("PAPERFORGE_TRANS_FONT") {
        if spec.path == Path::new(&env) {
            return Some("PAPERFORGE_TRANS_FONT");
        }
    }
    if let Some(parent) = spec.path.parent() {
        if cached_font_dirs().iter().any(|d| d == parent) {
            return Some("cache");
        }
        if bundled_font_dirs().iter().any(|d| d == parent) {
            return Some("bundled");
        }
    }
    Some("system")
}

// ------------------------------------------------------------- wrapping ----

#[derive(Clone, Debug)]
struct Token {
    text: String,
    space_before: bool,
}

fn tokenize(line: &str) -> Vec<Token> {
    let chars: Vec<char> = line.chars().collect();
    let mut tokens: Vec<Token> = Vec::new();
    let mut i = 0usize; // char index
    let mut pending_space = false;
    let has_prefix = |i: usize, pat: &str| -> bool {
        let pat_chars: Vec<char> = pat.chars().collect();
        i + pat_chars.len() <= chars.len() && chars[i..i + pat_chars.len()] == pat_chars[..]
    };
    while i < chars.len() {
        let ch = chars[i];
        if ch.is_whitespace() {
            pending_space = true;
            i += 1;
            continue;
        }
        if ch == '<' && (has_prefix(i, "<sup>") || has_prefix(i, "<sub>") || has_prefix(i, "<b>")) {
            let end_tag: &[char] = if has_prefix(i, "<sup>") {
                &['<', '/', 's', 'u', 'p', '>']
            } else if has_prefix(i, "<sub>") {
                &['<', '/', 's', 'u', 'b', '>']
            } else {
                &['<', '/', 'b', '>']
            };
            let mut end: Option<usize> = None;
            let mut j = i;
            while j + end_tag.len() <= chars.len() {
                if &chars[j..j + end_tag.len()] == end_tag {
                    end = Some(j);
                    break;
                }
                j += 1;
            }
            if let Some(end) = end {
                let chunk: String = chars[i..end + end_tag.len()].iter().collect();
                i = end + end_tag.len();
                if let Some(last) = tokens.last_mut() {
                    if !pending_space {
                        last.text.push_str(&chunk);
                        pending_space = false;
                        continue;
                    }
                }
                tokens.push(Token {
                    text: chunk,
                    space_before: pending_space,
                });
                pending_space = false;
                continue;
            }
        }
        if CLOSE_PUNCT.contains(ch) && (is_cjk(ch) || !pending_space) {
            if let Some(last) = tokens.last_mut() {
                last.text.push(ch);
                pending_space = false;
                i += 1;
                continue;
            }
        }
        if is_cjk(ch) {
            i += 1;
            let space_before = pending_space;
            pending_space = false;
            if let Some(last) = tokens.last_mut() {
                if is_open_only(&last.text.clone()) {
                    last.text.push(ch);
                    continue;
                }
            }
            tokens.push(Token {
                text: ch.to_string(),
                space_before,
            });
            continue;
        }
        let start = i;
        while i < chars.len() && !chars[i].is_whitespace() && !is_cjk(chars[i]) {
            i += 1;
        }
        let chunk: String = chars[start..i].iter().collect();
        let space_before = pending_space;
        pending_space = false;
        if let Some(last) = tokens.last_mut() {
            if is_open_only(&last.text.clone()) {
                last.text.push_str(&chunk);
                continue;
            }
        }
        tokens.push(Token {
            text: chunk,
            space_before,
        });
    }
    tokens
}

fn wrap_script(seg: &str, script: Option<Script>) -> String {
    if seg.is_empty() {
        return String::new();
    }
    match script {
        Some(Script::Sup) => format!("<sup>{seg}</sup>"),
        Some(Script::Sub) => format!("<sub>{seg}</sub>"),
        None => seg.to_string(),
    }
}

fn split_token(
    token: &str,
    max_width: f64,
    font_size: f64,
    measurer: &mut Measurer,
    style: &str,
) -> Vec<String> {
    let segments = parse_rich_text(token);
    if segments.is_empty() {
        return vec![token.to_string()];
    }
    let mut pieces: Vec<String> = Vec::new();
    let mut done = String::new();
    let mut active_script: Option<Script> = None;
    let mut active_buf = String::new();
    for (seg, script) in segments {
        if !active_buf.is_empty() {
            done.push_str(&wrap_script(&active_buf, active_script));
            active_buf.clear();
        }
        active_script = script;
        for ch in seg.chars() {
            if !done.is_empty() || !active_buf.is_empty() {
                let mut cand_buf = active_buf.clone();
                cand_buf.push(ch);
                let mut cand = done.clone();
                cand.push_str(&wrap_script(&cand_buf, active_script));
                if measurer.width(&cand, font_size, style) > max_width {
                    let mut flushed = std::mem::take(&mut done);
                    flushed.push_str(&wrap_script(&active_buf, active_script));
                    pieces.push(flushed);
                    active_buf = ch.to_string();
                    continue;
                }
            }
            active_buf.push(ch);
        }
    }
    if !active_buf.is_empty() {
        done.push_str(&wrap_script(&active_buf, active_script));
    }
    if !done.is_empty() {
        pieces.push(done);
    }
    if pieces.is_empty() {
        vec![token.to_string()]
    } else {
        pieces
    }
}

/// Good-Rag inspired whole-paragraph balanced line breaker (Knuth-Plass DP).
/// Eliminates ugly 1–3 char widow/runt last lines (e.g. "伤。", "险。") and
/// smooths jagged right edges without EVER adding extra lines beyond greedy.
fn balance_paragraph_lines(
    tokens: &[Token],
    greedy_lines: Vec<String>,
    max_width: f64,
    first_indent: f64,
    font_size: f64,
    measurer: &mut Measurer,
    style: &str,
) -> Vec<String> {
    let target_line_count = greedy_lines.len();
    if target_line_count < 2 || tokens.len() < 4 || tokens.len() > 360 {
        return greedy_lines;
    }
    // Check whether the paragraph actually has a short widow/runt or uneven rag
    // worth balancing (fast-path skip when greedy already ends cleanly >= 45%).
    let last_w = measurer.width(greedy_lines.last().unwrap(), font_size, style);
    let last_ratio = last_w / max_width.max(1.0);
    let last_chars = strip_rich_tags(greedy_lines.last().unwrap())
        .trim()
        .chars()
        .count();
    let has_widow = last_ratio < 0.30 || last_chars <= 3;
    let is_justified_body = style == "body";
    // For justified prose, full lines are filled cleanly by CLReq justification;
    // only rebalance when the paragraph would otherwise end in a short widow.
    let has_uneven_rag = !is_justified_body
        && greedy_lines[..target_line_count - 1].iter().any(|ln| {
            let w = measurer.width(ln, font_size, style);
            w < max_width * 0.84
        });
    if !has_widow && !has_uneven_rag {
        return greedy_lines;
    }

    // Pre-verify every single token fits on a line (if any token had to be
    // char-split, keep greedy to preserve exact split_token rich-tag behavior).
    let space_w = measurer.width(" ", font_size, style);
    let mut tok_widths: Vec<f64> = Vec::with_capacity(tokens.len());
    for (idx, tok) in tokens.iter().enumerate() {
        let w = measurer.width(&tok.text, font_size, style);
        let limit = max_width - if idx == 0 { first_indent } else { 0.0 };
        if w > limit {
            return greedy_lines;
        }
        tok_widths.push(w);
    }

    // Prefix sums for O(1) approximate line width, verified by exact measurer
    // only on candidate edges near the measure limit.
    let n = tokens.len();
    let mut dp = vec![f64::INFINITY; n + 1];
    let mut line_cnt = vec![usize::MAX; n + 1];
    let mut prev = vec![0usize; n + 1];
    dp[0] = 0.0;
    line_cnt[0] = 0;

    let break_bonus = |tok_text: &str| -> f64 {
        let plain = strip_rich_tags(tok_text);
        let Some(last) = plain.trim_end().chars().last() else {
            return 0.0;
        };
        if matches!(last, '。' | '！' | '？' | '.' | '!' | '?') {
            -120.0
        } else if matches!(last, '，' | '、' | '；' | '：' | ',' | ';' | ':') {
            -45.0
        } else {
            0.0
        }
    };

    for i in 0..n {
        if !dp[i].is_finite() || line_cnt[i] >= target_line_count {
            continue;
        }
        let is_first_line = i == 0;
        let limit = max_width - if is_first_line { first_indent } else { 0.0 };
        let mut approx_w = 0.0;
        let mut line_buf = String::new();
        for j in i..n {
            let need_sp = j > i && tokens[j].space_before;
            approx_w += tok_widths[j] + if need_sp { space_w } else { 0.0 };
            if approx_w > limit * 1.06 {
                break;
            }
            if need_sp {
                line_buf.push(' ');
            }
            line_buf.push_str(&tokens[j].text);
            // Only measure exact width when approaching limit or finalizing line
            let exact_w = if approx_w > limit * 0.85 || j + 1 == n {
                measurer.width(&line_buf, font_size, style)
            } else {
                approx_w
            };
            if exact_w > limit {
                break;
            }
            let next_lines = line_cnt[i] + 1;
            if next_lines > target_line_count {
                break;
            }
            let fill = (exact_w / limit.max(1.0)).clamp(0.0, 1.0);
            let is_last = j + 1 == n;
            let cost = if is_last {
                // Good-Rag widow/runt punishment: strongly dislike < 28% last line
                // and effectively forbid 1–3 char lonely widows when avoidable.
                let plain_len = strip_rich_tags(&line_buf).trim().chars().count();
                let mut c = 0.0;
                if plain_len <= 3 {
                    c += 25000.0;
                } else if fill < 0.28 {
                    let deficit = (0.28 - fill) * 100.0;
                    c += 1500.0 + deficit * deficit * 4.0;
                }
                c
            } else {
                let short_pct = ((1.0 - fill) * 100.0).max(0.0);
                // Smooth cubic raggedness penalty (Good-Rag shortPower = 3)
                short_pct * short_pct * short_pct * 0.4 + break_bonus(&tokens[j].text)
            };
            let cand = dp[i] + cost;
            if cand < dp[j + 1] {
                dp[j + 1] = cand;
                line_cnt[j + 1] = next_lines;
                prev[j + 1] = i;
            }
        }
    }

    if !dp[n].is_finite() || line_cnt[n] > target_line_count {
        return greedy_lines;
    }
    let mut ranges: Vec<(usize, usize)> = Vec::with_capacity(line_cnt[n]);
    let mut cur = n;
    while cur > 0 {
        let p = prev[cur];
        ranges.push((p, cur));
        cur = p;
    }
    ranges.reverse();
    let mut out = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        let mut s = String::new();
        for (k, tok) in tokens[start..end].iter().enumerate() {
            if k > 0 && tok.space_before {
                s.push(' ');
            }
            s.push_str(&tok.text);
        }
        out.push(s.trim_end().to_string());
    }
    out
}

fn wrap_text(
    text: &str,
    max_width: f64,
    font_size: f64,
    measurer: &mut Measurer,
    style: &str,
    first_indent: f64,
) -> Vec<String> {
    if max_width <= 0.0 {
        let plain = strip_rich_tags(text).trim().to_string();
        return if plain.is_empty() {
            Vec::new()
        } else {
            vec![plain]
        };
    }
    let mut lines: Vec<String> = Vec::new();
    for hard_line in text.split('\n') {
        if hard_line.trim().is_empty() {
            continue;
        }
        let tokens = tokenize(hard_line);
        let para_first_indent = if lines.is_empty() { first_indent } else { 0.0 };
        let mut greedy: Vec<String> = Vec::new();
        let mut cur = String::new();
        for tok in &tokens {
            let limit = max_width
                - if greedy.is_empty() {
                    para_first_indent
                } else {
                    0.0
                };
            let prefix = if tok.space_before && !cur.is_empty() {
                " "
            } else {
                ""
            };
            let candidate = format!("{}{}{}", cur, prefix, tok.text);
            if measurer.width(&candidate, font_size, style) <= limit {
                cur = candidate;
                continue;
            }
            if !cur.is_empty() {
                greedy.push(cur.trim_end().to_string());
            }
            let limit = max_width
                - if greedy.is_empty() {
                    para_first_indent
                } else {
                    0.0
                };
            if measurer.width(&tok.text, font_size, style) <= limit {
                cur = tok.text.clone();
            } else {
                let pieces = split_token(&tok.text, limit, font_size, measurer, style);
                let n = pieces.len();
                greedy.extend(pieces[..n - 1].iter().cloned());
                cur = pieces.into_iter().last().unwrap_or_default();
            }
        }
        if !cur.is_empty() {
            greedy.push(cur.trim_end().to_string());
        }
        let balanced = balance_paragraph_lines(
            &tokens,
            greedy,
            max_width,
            para_first_indent,
            font_size,
            measurer,
            style,
        );
        lines.extend(balanced);
    }
    lines
}

fn join_wrapped(lines: &[String]) -> String {
    let mut result = String::new();
    for line in lines {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if result.is_empty() {
            result = line.to_string();
        } else if visible_last_char(&result).map(is_cjk).unwrap_or(false)
            && visible_first_char(line).map(is_cjk).unwrap_or(false)
        {
            result.push_str(line);
        } else {
            result.push(' ');
            result.push_str(line);
        }
    }
    result
}

// -------------------------------------------------------------- results ----

#[derive(Clone, Debug)]
pub struct PlacedLine {
    pub unit_id: String,
    pub page: u32,
    pub rect: Rect,
    pub text: String,
    pub font_size: f64,
    pub style: String,
    pub justify: bool,
    pub char_spacing: f64,
    pub justify_extra: f64,
    pub runs: Vec<RichRun>,
}

impl PlacedLine {
    pub fn to_json(&self) -> serde_json::Value {
        let mut obj = serde_json::Map::new();
        obj.insert("unit_id".into(), serde_json::json!(self.unit_id));
        obj.insert("page".into(), serde_json::json!(self.page));
        obj.insert("text".into(), serde_json::json!(self.text));
        obj.insert("bbox".into(), serde_json::json!(self.rect.to_list()));
        obj.insert("font_size".into(), serde_json::json!(self.font_size));
        obj.insert("style".into(), serde_json::json!(self.style));
        if self.justify {
            obj.insert("justify".into(), serde_json::json!(true));
            obj.insert("char_spacing".into(), serde_json::json!(self.char_spacing));
        }
        serde_json::Value::Object(obj)
    }
}

#[derive(Clone, Debug, Default)]
pub struct TypesetResult {
    pub lines: Vec<PlacedLine>,
    pub scale: f64,
    pub extension_pages: Vec<u32>,
    pub overflow: bool,
    pub overflow_units: usize,
    pub frames: Vec<Frame>,
    pub min_font_ratio: Option<f64>,
    pub shrunken_units: usize,
    pub rendered_block_ids: HashSet<String>,
}

// ------------------------------------------------------------- internal ----

fn unit_style(unit: &TranslationUnit) -> String {
    if unit.kind == "title" || unit.role == "paper_title" {
        "title".into()
    } else if unit.kind == "table_cell" || unit.role == "table_cell" {
        "table_cell".into()
    } else if unit.kind == "heading" || role_in(&unit.role, HEADING_ROLES) {
        "heading".into()
    } else if unit.kind == "caption" || role_in(&unit.role, CAPTION_ROLES) {
        "caption".into()
    } else if unit.kind == "footnote" || unit.role == "footnote" {
        "footnote".into()
    } else {
        "body".into()
    }
}

fn is_anchor_unit(unit: &TranslationUnit, anchor_block_ids: &HashSet<String>) -> bool {
    if unit.block_ids.is_empty() {
        return false;
    }
    if !unit.block_ids.iter().all(|b| anchor_block_ids.contains(b)) {
        return false;
    }
    ANCHOR_ROLES.contains(&unit.role.as_str()) || ANCHOR_KINDS.contains(&unit.kind.as_str())
}

fn cjk_min_font(style: &str) -> f64 {
    match style {
        "heading" => 7.5,
        "caption" => 7.0,
        "footnote" => 6.5,
        "table_cell" | "table_header" => 6.0,
        "title" => 10.0,
        _ => 9.0,
    }
}

fn unit_min_font(style: &str, base_fs: f64, body_median: f64, cjk: bool) -> f64 {
    let floor = if style == "title" {
        (body_median * 0.9).max(10.0)
    } else if cjk {
        cjk_min_font(style)
    } else {
        4.0
    };
    floor.min(base_fs).max(4.0)
}

fn cjk_line_factor(style: &str) -> f64 {
    match style {
        "heading" => 1.22,
        "caption" => 1.36,
        "footnote" => 1.32,
        "table_cell" | "table_header" => 1.15,
        "title" => 1.26,
        _ => 1.46,
    }
}

fn heading_ratio(level: u32) -> f64 {
    match level.min(4) {
        1 => 1.30,
        2 => 1.18,
        3 => 1.08,
        _ => 1.0,
    }
}

fn is_heading_unit(unit: &TranslationUnit) -> bool {
    !(unit.kind == "title" || unit.role == "paper_title")
        && (unit.kind == "heading" || role_in(&unit.role, HEADING_ROLES))
}

fn effective_font_size_with_mode(
    unit: &TranslationUnit,
    body_median: f64,
    use_raw_heading: bool,
) -> f64 {
    let raw = if unit.font_size > 0.0 && unit.font_size.is_finite() {
        unit.font_size
    } else {
        body_median
    }
    .max(1.0);
    if unit.kind == "title" || unit.role == "paper_title" {
        return if raw >= body_median * 1.25 {
            raw
        } else {
            raw.max(body_median * 1.8)
        };
    }
    if is_heading_unit(unit) {
        let level = unit.heading_level.filter(|&l| l > 0).unwrap_or(1);
        if use_raw_heading && raw >= body_median * 1.05 {
            return raw;
        }
        return body_median * heading_ratio(level);
    }
    raw
}

fn heading_sizes_monotonic(units: &[TranslationUnit], body_median: f64) -> bool {
    let mut mins: [Option<f64>; 5] = [None; 5];
    let mut maxs: [Option<f64>; 5] = [None; 5];
    for unit in units {
        if !is_heading_unit(unit) {
            continue;
        }
        let level = unit.heading_level.filter(|&l| l > 0).unwrap_or(1).min(4) as usize;
        let size = effective_font_size_with_mode(unit, body_median, true);
        mins[level] = Some(mins[level].map_or(size, |m| m.min(size)));
        maxs[level] = Some(maxs[level].map_or(size, |m| m.max(size)));
    }
    for (l1, min_hi) in mins.iter().enumerate().skip(1) {
        let Some(min_hi) = min_hi else { continue };
        for max_lo in maxs.iter().skip(l1 + 1) {
            let Some(max_lo) = max_lo else { continue };
            if min_hi + 1e-6 < *max_lo {
                return false;
            }
        }
    }
    true
}

fn merge_flow_frames(
    frames: &[Frame],
    anchor_frames: &[Frame],
    layout: &LayoutSkeleton,
) -> Vec<Frame> {
    if frames.is_empty() {
        return Vec::new();
    }
    let mut merged: Vec<Frame> = Vec::new();
    for frame in frames {
        if merged.is_empty() {
            merged.push(frame.clone());
            continue;
        }
        let prev_idx = merged.len() - 1;
        let prev = merged[prev_idx].clone();
        let same_page = prev.page == frame.page;
        let overlap = prev.rect.horizontal_overlap(&frame.rect);
        let min_width = prev.rect.width().min(frame.rect.width());
        let gap = frame.rect.y0 - prev.rect.y1;
        let candidate = Rect::new(
            prev.rect.x0.min(frame.rect.x0),
            prev.rect.y0.min(frame.rect.y0),
            prev.rect.x1.max(frame.rect.x1),
            prev.rect.y1.max(frame.rect.y1),
        );
        let mut blocked = false;
        if same_page {
            'outer: for (opage, orect) in anchor_frames
                .iter()
                .map(|f| (f.page, &f.rect))
                .chain(layout.floats.iter().map(|f| (f.page, &f.rect)))
                .chain(
                    layout
                        .blocks
                        .iter()
                        .filter(|b| {
                            !is_translatable(b) && b.rect.width() > 0.0 && b.rect.height() > 0.0
                        })
                        .map(|b| (b.page, &b.rect)),
                )
            {
                if opage != frame.page {
                    continue;
                }
                if orect.horizontal_overlap(&candidate) <= 1.0
                    || orect.vertical_overlap(&candidate) <= 1.0
                {
                    continue;
                }
                let between_frames =
                    orect.y0 >= prev.rect.y0 - 1.0 && orect.y1 <= frame.rect.y1 + 1.0;
                let already_hit_prev = orect.horizontal_overlap(&prev.rect) > 1.0
                    && orect.vertical_overlap(&prev.rect) > 1.0;
                let already_hit_curr = orect.horizontal_overlap(&frame.rect) > 1.0
                    && orect.vertical_overlap(&frame.rect) > 1.0;
                if between_frames || (!already_hit_prev && !already_hit_curr) {
                    blocked = true;
                    break 'outer;
                }
            }
        }
        let max_width = prev.rect.width().max(frame.rect.width());
        let page_width = layout
            .page_sizes
            .get(&frame.page)
            .map(|s| s.0)
            .unwrap_or(595.276);
        let width_ratio = if min_width > 0.0 {
            max_width / min_width
        } else {
            f64::INFINITY
        };
        let aligned = (prev.rect.x0 - frame.rect.x0).abs() <= 24.0
            || (prev.rect.x1 - frame.rect.x1).abs() <= 24.0;
        let column_like = max_width <= 0.75 * page_width;
        let gap_lim = 60.0f64.max(0.8 * prev.rect.height().min(frame.rect.height()));
        let prev_has_heading = prev.block_ids.iter().any(|bid| {
            layout
                .blocks
                .iter()
                .any(|b| &b.block_id == bid && role_in(&b.role, HEADING_ROLES))
        });
        let curr_has_heading = frame.block_ids.iter().any(|bid| {
            layout
                .blocks
                .iter()
                .any(|b| &b.block_id == bid && role_in(&b.role, HEADING_ROLES))
        });
        let can_merge = same_page
            && min_width > 0.0
            && overlap >= 0.70 * min_width
            && (-gap_lim <= gap && gap <= 24.0)
            && aligned
            && (width_ratio <= 1.6 || (column_like && (prev_has_heading || curr_has_heading)))
            && !blocked;
        if can_merge {
            let target = &mut merged[prev_idx];
            target.rect = candidate;
            target.block_ids.extend(frame.block_ids.iter().cloned());
            target.order = target.order.min(frame.order);
        } else {
            merged.push(frame.clone());
        }
    }
    merged
}

struct Ctx {
    measurer: Measurer,
    scale: f64,
    allow_extension: bool,
    cjk: bool,
    body_median: f64,
    use_raw_heading: bool,
    ext_next: u32,
    extension_pages: Vec<u32>,
    min_font_ratio: Option<f64>,
    shrunken: HashSet<String>,
}

impl Ctx {
    fn note_shrink(&mut self, unit_id: &str, ratio: f64) {
        if ratio < 0.999 {
            self.shrunken.insert(unit_id.to_string());
        }
        self.min_font_ratio = Some(match self.min_font_ratio {
            Some(m) => m.min(ratio),
            None => ratio,
        });
    }

    fn add_extension_frames(
        &mut self,
        pool: &mut Vec<Frame>,
        layout: &LayoutSkeleton,
        full_width: bool,
    ) {
        let page = self.ext_next;
        self.ext_next += 1;
        self.extension_pages.push(page);
        let cols = &layout.template_columns;
        if full_width {
            let (x0, x1) = if !cols.is_empty() {
                (
                    cols.iter().map(|c| c.0).fold(f64::INFINITY, f64::min),
                    cols.iter().map(|c| c.1).fold(f64::NEG_INFINITY, f64::max),
                )
            } else {
                let page_w = layout.page_sizes.get(&1).map(|s| s.0).unwrap_or(595.276);
                (0.07 * page_w, 0.93 * page_w)
            };
            pool.push(Frame {
                frame_id: format!("ext_p{}_anchor", page),
                page,
                column: -1,
                rect: Rect::new(x0, layout.template_top, x1, layout.template_bottom),
                order: 1_000_000_000 + pool.len() as i64,
                block_ids: Vec::new(),
            });
            return;
        }
        for (idx, &(x0, x1)) in cols.iter().enumerate() {
            pool.push(Frame {
                frame_id: format!("ext_p{}_f{}", page, idx),
                page,
                column: idx as i32,
                rect: Rect::new(x0, layout.template_top, x1, layout.template_bottom),
                order: 1_000_000_000 + pool.len() as i64,
                block_ids: Vec::new(),
            });
        }
    }
}

struct Stream {
    pool: Vec<Frame>,
    fi: usize,
    cursor_y: f64,
}

impl Stream {
    fn ensure_first(
        &mut self,
        ctx: &mut Ctx,
        layout: &LayoutSkeleton,
        anchor_stream: bool,
    ) -> bool {
        if !self.pool.is_empty() {
            return true;
        }
        if !ctx.allow_extension {
            return false;
        }
        ctx.add_extension_frames(&mut self.pool, layout, anchor_stream);
        if !self.pool.is_empty() {
            self.cursor_y = self.pool[0].rect.y0;
            return true;
        }
        false
    }

    fn advance(&mut self, ctx: &mut Ctx, layout: &LayoutSkeleton, anchor_stream: bool) -> bool {
        self.fi += 1;
        if self.fi < self.pool.len() {
            self.cursor_y = self.pool[self.fi].rect.y0;
            return true;
        }
        if ctx.allow_extension {
            let before = self.pool.len();
            ctx.add_extension_frames(&mut self.pool, layout, anchor_stream);
            if self.pool.len() > before && self.fi < self.pool.len() {
                self.cursor_y = self.pool[self.fi].rect.y0;
                return true;
            }
        }
        false
    }
}

#[allow(clippy::too_many_arguments)]
fn make_line(
    ctx: &Ctx,
    unit_id: &str,
    page: u32,
    rect: Rect,
    text: String,
    font_size: f64,
    style: &str,
    justify: bool,
    char_spacing: f64,
    justify_extra: f64,
) -> PlacedLine {
    let runs = styled_runs(&text, style, &ctx.measurer.typography);
    PlacedLine {
        unit_id: unit_id.to_string(),
        page,
        rect,
        text,
        font_size,
        style: style.to_string(),
        justify,
        char_spacing,
        justify_extra,
        runs,
    }
}

struct StreamOutput {
    lines: Vec<PlacedLine>,
    overflow_units: Vec<String>,
    stop: bool,
    vertical_overflow: bool,
}

fn only_trailing_headings_remain(stream_units: &[&TranslationUnit], from_idx: usize) -> bool {
    let remaining: Vec<&TranslationUnit> = stream_units[from_idx..]
        .iter()
        .copied()
        .filter(|u| !u.target_text.trim().is_empty())
        .collect();
    !remaining.is_empty() && remaining.len() <= 2 && remaining.iter().all(|u| is_heading_unit(u))
}

fn truncate_to_width(
    text: &str,
    max_width: f64,
    font_size: f64,
    measurer: &mut Measurer,
    style: &str,
) -> String {
    if measurer.width(text, font_size, style) <= max_width {
        return text.to_string();
    }
    let plain = strip_rich_tags(text);
    let ellipsis = "…";
    let mut out = String::new();
    for ch in plain.chars() {
        let mut cand = out.clone();
        cand.push(ch);
        cand.push_str(ellipsis);
        if measurer.width(&cand, font_size, style) > max_width {
            break;
        }
        out.push(ch);
    }
    if out.is_empty() {
        plain.chars().take(1).collect()
    } else {
        format!("{out}{ellipsis}")
    }
}

fn bump_cursor_past_collisions(
    page: u32,
    frame_rect: &Rect,
    cursor_y: f64,
    line_h: f64,
    placed: &[(u32, Rect)],
) -> f64 {
    let mut y = cursor_y;
    for _ in 0..32 {
        let mut bumped = false;
        for &(pno, prect) in placed {
            if pno != page {
                continue;
            }
            if prect.horizontal_overlap(frame_rect) <= 4.0 {
                continue;
            }
            if y < prect.y1 + 0.5 && y + line_h > prect.y0 - 0.5 {
                y = prect.y1 + 0.5;
                bumped = true;
            }
        }
        if !bumped {
            break;
        }
    }
    y
}

fn push_overflow(overflow_units: &mut Vec<String>, unit_id: &str) {
    if !overflow_units.iter().any(|id| id == unit_id) {
        overflow_units.push(unit_id.to_string());
    }
}

fn run_stream(
    ctx: &mut Ctx,
    stream_units: &[&TranslationUnit],
    base_frames: &[Frame],
    layout: &LayoutSkeleton,
    anchor_stream: bool,
    initial_placed: &[(u32, Rect)],
) -> StreamOutput {
    let mut st = Stream {
        pool: base_frames.to_vec(),
        fi: 0,
        cursor_y: base_frames.first().map(|f| f.rect.y0).unwrap_or(0.0),
    };
    let mut lines: Vec<PlacedLine> = Vec::new();
    let mut overflow_units: Vec<String> = Vec::new();
    let mut vertical_overflow = false;

    if !stream_units.is_empty() && !st.ensure_first(ctx, layout, anchor_stream) {
        return StreamOutput {
            lines,
            overflow_units: stream_units.iter().map(|u| u.unit_id.clone()).collect(),
            stop: true,
            vertical_overflow: true,
        };
    }

    let mut initial_block_frame: HashMap<String, usize> = HashMap::new();
    for (idx, frame) in st.pool.iter().enumerate() {
        for bid in &frame.block_ids {
            initial_block_frame.entry(bid.clone()).or_insert(idx);
        }
    }

    // Pre-compute unit counts per frame & uniform container scale for multi-unit
    // anchor flow containers (e.g. structured abstracts merged into one Frame).
    let unit_target_frames: Vec<Option<usize>> = stream_units
        .iter()
        .map(|u| {
            u.block_ids
                .iter()
                .find_map(|b| initial_block_frame.get(b).copied())
        })
        .collect();
    let mut frame_unit_counts: HashMap<usize, usize> = HashMap::new();
    for tf in unit_target_frames.iter().flatten() {
        *frame_unit_counts.entry(*tf).or_insert(0) += 1;
    }
    let table_header_ids: HashSet<&str> = layout
        .blocks
        .iter()
        .filter(|b| b.role == "table_cell" && b.zone == "TABLE_HEADER")
        .map(|b| b.block_id.as_str())
        .collect();
    // Elastic Optical Box Fill for multi-unit anchor flow containers (e.g. structured abstracts):
    // Returns `(font_scale, line_factor_mult, gap_mult)` — shrinks smoothly when dense,
    // and gently expands (up to 1.08x font + 1.10x leading + 1.65x paragraph gap) when
    // shorter Chinese text leaves > 22% awkward empty space inside a shaded box or abstract.
    let mut anchor_container_scales: HashMap<usize, (f64, f64, f64)> = HashMap::new();
    if anchor_stream {
        for (&fi, &cnt) in &frame_unit_counts {
            if cnt <= 1 || fi >= st.pool.len() {
                continue;
            }
            let frame = &st.pool[fi];
            let avail_h = frame.rect.height();
            let member_indices: Vec<usize> = unit_target_frames
                .iter()
                .enumerate()
                .filter(|(_, tf)| **tf == Some(fi))
                .map(|(i, _)| i)
                .collect();
            let measure_container = |k: f64, lf_m: f64, gap_m: f64, ctx: &mut Ctx| -> f64 {
                let mut total_h = 0.0f64;
                for (pos, &ui) in member_indices.iter().enumerate() {
                    let u = stream_units[ui];
                    let mut ut = crate::mathrich::normalize_inline_latex(u.target_text.trim());
                    if ut.is_empty() {
                        continue;
                    }
                    let ustyle = unit_style(u);
                    if ctx.cjk {
                        ut = restore_dropped_citation_superscripts(&u.text, &ut);
                        ut = normalize_cjk_micro_spaces(&ut);
                        ut = decorate_lead_in_bold(&ut, &ustyle, &u.role);
                    }
                    let mut raw_u_fs =
                        effective_font_size_with_mode(u, ctx.body_median, ctx.use_raw_heading);
                    if ctx.cjk {
                        raw_u_fs = raw_u_fs.max(cjk_min_font(&ustyle));
                    }
                    let base_u_fs = (raw_u_fs * ctx.scale).max(4.0);
                    let min_u_fs = unit_min_font(&ustyle, base_u_fs, ctx.body_median, ctx.cjk);
                    let u_fs = (base_u_fs * k).max(min_u_fs);
                    let u_lf = (if ctx.cjk {
                        cjk_line_factor(&ustyle)
                    } else {
                        1.32
                    }) * lf_m;
                    if pos > 0 && ustyle == "heading" {
                        total_h += 0.65 * u_fs * gap_m;
                    }
                    let n_ln = wrap_text(
                        &ut,
                        frame.rect.width(),
                        u_fs,
                        &mut ctx.measurer,
                        &ustyle,
                        0.0,
                    )
                    .len();
                    total_h += (n_ln as f64) * u_fs * u_lf;
                    if pos + 1 < member_indices.len() {
                        total_h += u_fs * if ustyle == "heading" { 0.25 } else { 0.42 } * gap_m;
                    }
                }
                total_h
            };

            let nat_h = measure_container(1.0, 1.0, 1.0, ctx);
            if nat_h <= avail_h + 0.5 {
                // Elastic Optical Fill: if natural Chinese fills < 78% of container height,
                // gently breathe out font (+0..8%), leading (+0..10%), and paragraph rhythm
                // (+0..65%) toward an editorial 84–90% optical fill!
                let mut best = (1.0f64, 1.0f64, 1.0f64);
                if ctx.cjk && avail_h > 40.0 && nat_h < avail_h * 0.78 {
                    let target_max = avail_h * 0.90;
                    for &(ck, clf, cg) in &[
                        (1.00, 1.05, 1.25),
                        (1.03, 1.07, 1.40),
                        (1.06, 1.09, 1.55),
                        (1.08, 1.11, 1.68),
                    ] {
                        let h = measure_container(ck, clf, cg, ctx);
                        if h <= target_max {
                            best = (ck, clf, cg);
                        } else {
                            break;
                        }
                    }
                }
                anchor_container_scales.insert(fi, best);
            } else {
                let mut chosen_k = 0.72f64;
                let mut k = 0.97f64;
                while k >= 0.72 - 1e-6 {
                    if measure_container(k, 1.0, 1.0, ctx) <= avail_h + 0.5 {
                        chosen_k = k;
                        break;
                    }
                    chosen_k = k;
                    k -= 0.03;
                }
                anchor_container_scales.insert(fi, (chosen_k, 1.0, 1.0));
            }
        }
    }

    let mut stop = false;
    let mut prev_placed_frame: Option<usize> = None;
    let mut placed_non_table_boxes: Vec<(u32, Rect)> = initial_placed.to_vec();
    'units: for unit_idx in 0..stream_units.len() {
        let unit = stream_units[unit_idx];
        let target_frame = unit_target_frames[unit_idx];
        let in_multi_anchor_container = anchor_stream
            && target_frame
                .and_then(|tf| frame_unit_counts.get(&tf).copied())
                .unwrap_or(0)
                > 1;
        if let Some(tf) = target_frame {
            if tf < st.pool.len() {
                if anchor_stream {
                    if prev_placed_frame != Some(tf) {
                        st.fi = tf;
                        st.cursor_y = st.pool[tf].rect.y0;
                    }
                } else if tf > st.fi {
                    st.fi = tf;
                    st.cursor_y = st.pool[tf].rect.y0;
                }
            }
        }
        let mut text = crate::mathrich::normalize_inline_latex(unit.target_text.trim());
        if text.is_empty() {
            continue;
        }
        let next_nonempty_idx = (unit_idx + 1..stream_units.len())
            .find(|&j| !stream_units[j].target_text.trim().is_empty());
        let has_next_unit = next_nonempty_idx.is_some();
        let next_target_frame = next_nonempty_idx.and_then(|j| unit_target_frames[j]);
        let mut style = unit_style(unit);
        if style == "table_cell"
            && unit
                .block_ids
                .iter()
                .any(|b| table_header_ids.contains(b.as_str()))
        {
            style = "table_header".to_string();
        }
        if ctx.cjk {
            text = restore_dropped_citation_superscripts(&unit.text, &text);
            text = normalize_cjk_micro_spaces(&text);
            text = decorate_lead_in_bold(&text, &style, &unit.role);
        }
        // Prevent any non-table frame transition from rewinding `cursor_y` onto an
        // already-placed line on the same page in an overlapping horizontal band
        // (eliminates double-printed overlapping lines on fragmented 2-col OCR & footnotes).
        if style != "table_cell" && style != "table_header" && st.fi < st.pool.len() {
            let cur_frame = &st.pool[st.fi];
            for &(pno, prect) in &placed_non_table_boxes {
                if pno == cur_frame.page
                    && prect.horizontal_overlap(&cur_frame.rect) > 4.0
                    && st.cursor_y < prect.y1 + 0.5
                    && prect.y0 < cur_frame.rect.y1 + 4.0
                    && (st.cursor_y - prect.y0).abs() <= (cur_frame.rect.height() + 40.0)
                {
                    st.cursor_y = st.cursor_y.max(prect.y1 + 0.5);
                }
            }
        }
        let mut raw_fs = effective_font_size_with_mode(unit, ctx.body_median, ctx.use_raw_heading);
        if ctx.cjk {
            raw_fs = raw_fs.max(cjk_min_font(&style));
        }
        let base_fs = (raw_fs * ctx.scale).max(4.0);
        let min_fs = unit_min_font(&style, base_fs, ctx.body_median, ctx.cjk);
        let line_factor = if ctx.cjk {
            cjk_line_factor(&style)
        } else {
            1.32
        };
        let mut fs = base_fs;
        let mut first_line_done = false;
        let indent_enabled = ctx.cjk
            && style == "body"
            && unit.kind == "paragraph"
            && unit.role != "abstract_body"
            && unit.role != "callout_box"
            && !text.trim_start().starts_with("<b>");

        let anchor_min: Option<f64> = if anchor_stream {
            Some(if ctx.cjk {
                0.72
            } else if unit.role == "abstract_body" {
                0.65
            } else {
                0.55
            })
        } else if ["title", "heading", "caption"].contains(&unit.kind.as_str()) {
            Some(0.55)
        } else {
            None
        };

        // Multi-frame caption chain.
        let mut chain: Vec<usize> = Vec::new();
        if anchor_stream && unit.block_ids.len() > 1 {
            let unit_blocks: HashSet<&String> = unit.block_ids.iter().collect();
            chain = st
                .pool
                .iter()
                .enumerate()
                .filter(|(_, f)| f.block_ids.iter().any(|b| unit_blocks.contains(b)))
                .map(|(i, _)| i)
                .collect();
        }
        let anchor_slot_end: Option<usize> = if anchor_stream {
            if !chain.is_empty() {
                chain.last().copied()
            } else if let Some(tf) = target_frame {
                Some(tf)
            } else if st.fi < st.pool.len() {
                Some(st.fi)
            } else {
                None
            }
        } else {
            None
        };
        if chain.len() >= 2 {
            let chain_frames: Vec<Frame> = chain.iter().map(|&i| st.pool[i].clone()).collect();
            let chain_width = chain_frames
                .iter()
                .map(|f| f.rect.width())
                .fold(f64::INFINITY, f64::min);
            let min_k = if ctx.cjk { 0.72 } else { 0.55 };
            let mut chosen_fs: Option<f64> = None;
            let mut all_lines: Vec<String> = Vec::new();
            let mut k = 1.0f64;
            while k >= min_k - 1e-6 {
                let cand_fs = (base_fs * k).max(min_fs);
                let cand_lh = cand_fs * line_factor;
                let candidate_lines =
                    wrap_text(&text, chain_width, cand_fs, &mut ctx.measurer, &style, 0.0);
                let total_capacity: usize = chain_frames
                    .iter()
                    .map(|cf| (((cf.rect.height() + 0.5) / cand_lh) as i64).max(0) as usize)
                    .sum();
                if candidate_lines.len() <= total_capacity {
                    chosen_fs = Some(cand_fs);
                    all_lines = candidate_lines;
                    break;
                }
                if cand_fs <= min_fs + 1e-6 {
                    break;
                }
                k -= 0.03;
            }
            let chosen = match chosen_fs {
                Some(v) => v,
                None => {
                    let v = (base_fs * min_k).max(min_fs);
                    all_lines = wrap_text(&text, chain_width, v, &mut ctx.measurer, &style, 0.0);
                    v
                }
            };
            ctx.note_shrink(&unit.unit_id, chosen / base_fs);
            let chain_lh = chosen * line_factor;
            let capacities: Vec<usize> = chain_frames
                .iter()
                .map(|cf| (((cf.rect.height() + 0.5) / chain_lh) as i64).max(0) as usize)
                .collect();
            let mut counts = vec![0usize; chain_frames.len()];
            let mut remaining = all_lines.len();
            for idx in 0..chain_frames.len() {
                let cap_after: usize = capacities[idx + 1..].iter().sum();
                let min_needed = remaining.saturating_sub(cap_after);
                let remaining_frames = chain_frames.len() - idx;
                let target = remaining.div_ceil(remaining_frames);
                let take = capacities[idx].min(min_needed.max(target)).min(remaining);
                counts[idx] = take;
                remaining -= take;
            }
            if remaining > 0 {
                push_overflow(&mut overflow_units, &unit.unit_id);
                vertical_overflow = true;
            }
            let mut cursor = 0usize;
            for (cf, &count) in chain_frames.iter().zip(counts.iter()) {
                let mut y = cf.rect.y0;
                for line in &all_lines[cursor..cursor + count] {
                    let width = ctx.measurer.width(line, chosen, &style);
                    if width > cf.rect.width() + 0.5 {
                        push_overflow(&mut overflow_units, &unit.unit_id);
                    }
                    lines.push(make_line(
                        ctx,
                        &unit.unit_id,
                        cf.page,
                        Rect::new(cf.rect.x0, y, cf.rect.x0 + width, y + chain_lh),
                        line.clone(),
                        chosen,
                        &style,
                        false,
                        0.0,
                        0.0,
                    ));
                    y += chain_lh;
                }
                cursor += count;
            }
            if has_next_unit {
                st.fi = chain[chain.len() - 1];
                st.cursor_y = st.pool[st.fi].rect.y1;
            }
            continue 'units;
        }

        let heading_level = unit.heading_level.filter(|&l| l > 0).unwrap_or(1);
        if ctx.cjk && style == "heading" && st.fi < st.pool.len() {
            let frame = st.pool[st.fi].clone();
            if st.cursor_y > frame.rect.y0 + 1.0 {
                let gap_factor = match heading_level {
                    1 => 0.70,
                    2 => 0.55,
                    3 => 0.40,
                    _ => 0.30,
                };
                let gap = gap_factor * base_fs;
                if st.cursor_y + gap + base_fs * line_factor <= frame.rect.y1 + 0.5 {
                    st.cursor_y += gap;
                }
            }
        }

        // Make sure a frame can host the first line at base size.
        if st.fi >= st.pool.len() {
            let mut extended = false;
            if !anchor_stream && ctx.allow_extension {
                let before = st.pool.len();
                ctx.add_extension_frames(&mut st.pool, layout, anchor_stream);
                if st.pool.len() > before && st.fi < st.pool.len() {
                    st.cursor_y = st.pool[st.fi].rect.y0;
                    extended = true;
                }
            }
            if !extended {
                push_overflow(&mut overflow_units, &unit.unit_id);
                vertical_overflow = true;
                if anchor_stream {
                    continue 'units;
                }
                stop = true;
            }
        } else if anchor_min.is_none() {
            let frame = &st.pool[st.fi];
            if st.cursor_y + fs * line_factor > frame.rect.y1 + 0.05
                && !st.advance(ctx, layout, anchor_stream)
            {
                push_overflow(&mut overflow_units, &unit.unit_id);
                vertical_overflow = true;
                stop = true;
            }
        }
        if stop {
            break 'units;
        }

        let mut container_lf_mult = 1.0f64;
        let mut container_gap_mult = 1.0f64;
        if in_multi_anchor_container {
            if let Some(&(k, lf_m, gap_m)) =
                target_frame.and_then(|tf| anchor_container_scales.get(&tf))
            {
                fs = (base_fs * k).max(min_fs);
                container_lf_mult = lf_m;
                container_gap_mult = gap_m;
                ctx.note_shrink(&unit.unit_id, (fs / base_fs).min(1.0));
            }
        } else if style == "table_cell" || style == "table_header" {
            // Single-line tight fit for table cells: shrink horizontally if needed so the
            // translated label NEVER wraps onto the next table row or clips off the right margin.
            if st.fi < st.pool.len() {
                let frame = &st.pool[st.fi];
                let page_w = layout
                    .page_sizes
                    .get(&frame.page)
                    .map(|s| s.0)
                    .unwrap_or(595.276);
                let cell_max_w = frame
                    .rect
                    .width()
                    .min((page_w - 14.0 - frame.rect.x0).max(16.0))
                    .max(12.0);
                let mut k = 1.0f64;
                while k >= 0.45 - 1e-6 {
                    let cand_fs = (base_fs * k).max(5.0);
                    if ctx.measurer.width(&text, cand_fs, &style) <= cell_max_w + 0.5 {
                        fs = cand_fs;
                        break;
                    }
                    fs = cand_fs;
                    k -= 0.04;
                }
                if ctx.measurer.width(&text, fs, &style) > cell_max_w * 1.05 {
                    text = truncate_to_width(&text, cell_max_w, fs, &mut ctx.measurer, &style);
                }
            }
        } else if let Some(amin) = anchor_min {
            let mut attempts = 0;
            let mut fit_found = false;
            while attempts < 3 && st.fi < st.pool.len() {
                let frame = st.pool[st.fi].clone();
                let avail = frame.rect.y1 - st.cursor_y;
                let mut fitted: Option<f64> = None;
                let mut k = 1.0f64;
                while k >= amin - 1e-6 {
                    let cand_fs = (base_fs * k).max(min_fs);
                    let cand_lh = cand_fs * line_factor;
                    let n_lines = wrap_text(
                        &text,
                        frame.rect.width(),
                        cand_fs,
                        &mut ctx.measurer,
                        &style,
                        0.0,
                    )
                    .len();
                    if (n_lines as f64) * cand_lh <= avail + 0.05 {
                        fitted = Some(cand_fs);
                        break;
                    }
                    if cand_fs <= min_fs + 1e-6 {
                        break;
                    }
                    k -= 0.03;
                }
                if let Some(v) = fitted {
                    fs = v;
                    fit_found = true;
                    break;
                }
                // Clamp anchor units to their own frame chain; never steal an adjacent caption slot.
                let can_advance_own_slot = anchor_slot_end.is_some_and(|end| st.fi < end);
                if can_advance_own_slot && st.fi + 1 < st.pool.len() {
                    st.fi += 1;
                    st.cursor_y = st.pool[st.fi].rect.y0;
                    attempts += 1;
                    continue;
                }
                break;
            }
            if !fit_found {
                fs = (base_fs * amin).max(min_fs);
            }
            ctx.note_shrink(&unit.unit_id, fs / base_fs);
        }

        let mut line_h = fs * line_factor * container_lf_mult;

        // Short flow paragraph: shrink slightly inside current slot vs spilling.
        if !anchor_stream && st.fi < st.pool.len() {
            let probe_frame = st.pool[st.fi].clone();
            let probe_indent =
                if indent_enabled && !first_line_done && probe_frame.rect.width() >= 4.0 * fs {
                    2.0 * fs
                } else {
                    0.0
                };
            let probe_avail = probe_frame.rect.y1 - st.cursor_y;
            let probe_lines = wrap_text(
                &text,
                probe_frame.rect.width(),
                fs,
                &mut ctx.measurer,
                &style,
                probe_indent,
            );
            if !probe_lines.is_empty()
                && probe_lines.len() <= 6
                && (probe_lines.len() as f64) * line_h > probe_avail + 0.05
            {
                let mut k = 0.97f64;
                while k >= 0.75 - 1e-6 {
                    let cand_fs = (fs * k).max(min_fs);
                    let cand_lh = cand_fs * line_factor;
                    let cand_indent = if indent_enabled
                        && !first_line_done
                        && probe_frame.rect.width() >= 4.0 * cand_fs
                    {
                        2.0 * cand_fs
                    } else {
                        0.0
                    };
                    let cand_lines = wrap_text(
                        &text,
                        probe_frame.rect.width(),
                        cand_fs,
                        &mut ctx.measurer,
                        &style,
                        cand_indent,
                    );
                    if (cand_lines.len() as f64) * cand_lh <= probe_avail + 0.05 {
                        fs = cand_fs;
                        line_h = cand_lh;
                        break;
                    }
                    if cand_fs <= min_fs + 1e-6 {
                        break;
                    }
                    k -= 0.03;
                }
                ctx.note_shrink(&unit.unit_id, fs / base_fs);
            }
        }

        let after_gap = (if ctx.cjk {
            if style == "heading" {
                let f = match heading_level {
                    1 => 0.38,
                    2 => 0.32,
                    3 => 0.28,
                    _ => 0.25,
                };
                fs * f
            } else if unit.role == "abstract_body" {
                fs * 0.42
            } else {
                fs * if style == "body" { 0.45 } else { 0.32 }
            }
        } else {
            fs * 0.28
        }) * container_gap_mult;

        while !text.is_empty() {
            let mut unit_overflow_break = false;
            loop {
                if st.fi >= st.pool.len() {
                    if !anchor_stream && ctx.allow_extension {
                        let before = st.pool.len();
                        ctx.add_extension_frames(&mut st.pool, layout, anchor_stream);
                        if st.pool.len() > before && st.fi < st.pool.len() {
                            st.cursor_y = st.pool[st.fi].rect.y0;
                            break;
                        }
                    }
                    push_overflow(&mut overflow_units, &unit.unit_id);
                    vertical_overflow = true;
                    if anchor_stream {
                        unit_overflow_break = true;
                    } else {
                        stop = true;
                    }
                    break;
                }
                let frame = &st.pool[st.fi];
                if style != "table_cell" && style != "table_header" {
                    st.cursor_y = bump_cursor_past_collisions(
                        frame.page,
                        &frame.rect,
                        st.cursor_y,
                        line_h,
                        &placed_non_table_boxes,
                    );
                }
                let page_h = layout
                    .page_sizes
                    .get(&frame.page)
                    .map(|s| s.1)
                    .unwrap_or(790.866);
                let trailing_lone_heading = !anchor_stream
                    && st.fi + 1 >= st.pool.len()
                    && only_trailing_headings_remain(stream_units, unit_idx)
                    && st.cursor_y + line_h <= page_h * 0.96;
                let tight_single_ok = (style == "table_cell" || style == "table_header")
                    && fs <= frame.rect.height() + 3.0;
                if !tight_single_ok
                    && !trailing_lone_heading
                    && st.cursor_y + line_h > frame.rect.y1 + 0.05
                {
                    if anchor_stream {
                        if anchor_slot_end.is_some_and(|end| st.fi < end)
                            && st.fi + 1 < st.pool.len()
                        {
                            st.fi += 1;
                            st.cursor_y = st.pool[st.fi].rect.y0;
                            continue;
                        }
                        push_overflow(&mut overflow_units, &unit.unit_id);
                        vertical_overflow = true;
                        unit_overflow_break = true;
                        break;
                    }
                    if !st.advance(ctx, layout, anchor_stream) {
                        push_overflow(&mut overflow_units, &unit.unit_id);
                        vertical_overflow = true;
                        stop = true;
                        break;
                    }
                    continue;
                }
                break;
            }
            if stop || unit_overflow_break {
                break;
            }
            let frame = st.pool[st.fi].clone();
            let indent = if indent_enabled && !first_line_done && frame.rect.width() >= 4.0 * fs {
                2.0 * fs
            } else {
                0.0
            };
            let wrapped = if style == "table_cell" || style == "table_header" {
                vec![text.clone()]
            } else {
                wrap_text(
                    &text,
                    frame.rect.width(),
                    fs,
                    &mut ctx.measurer,
                    &style,
                    indent,
                )
            };
            if wrapped.is_empty() {
                text = String::new();
                break;
            }
            if (style == "table_cell" || style == "table_header") && !first_line_done {
                // Vertically center single-line table cell on the original row's visual band
                let row_cy = 0.5 * (frame.rect.y0 + frame.rect.y1);
                st.cursor_y = (row_cy - 0.5 * line_h).max(frame.rect.y0 - 2.0);
            }
            // Vertically ground shorter translated paper titles inside tall title boxes
            // so a 1-line Chinese title doesn't leave an awkward chasm above the author row.
            if style == "title" && !first_line_done {
                let total_h = (wrapped.len() as f64) * line_h;
                let avail_h = frame.rect.y1 - st.cursor_y;
                if avail_h > total_h + 10.0 {
                    st.cursor_y += 0.38 * (avail_h - total_h);
                }
            }
            // Inherit original title alignment: only center when the source title frame is
            // genuinely symmetrically inset on both left and right margins of the page.
            let title_centered = if style == "title" {
                let page_w = layout
                    .page_sizes
                    .get(&frame.page)
                    .map(|s| s.0)
                    .unwrap_or(595.276);
                let body_x0 = layout
                    .column_bands
                    .get(&frame.page)
                    .and_then(|bands| bands.first().map(|b| b.0))
                    .unwrap_or(0.08 * page_w);
                let left_margin = frame.rect.x0;
                let right_margin = (page_w - frame.rect.x1).max(0.0);
                left_margin > body_x0 + 18.0 && (left_margin - right_margin).abs() <= 18.0
            } else {
                false
            };
            let mut consumed = 0usize;
            let page_h = layout
                .page_sizes
                .get(&frame.page)
                .map(|s| s.1)
                .unwrap_or(790.866);
            let allow_trailing_heading_slack = !anchor_stream
                && st.fi + 1 >= st.pool.len()
                && only_trailing_headings_remain(stream_units, unit_idx);
            let effective_frame_y1 = if allow_trailing_heading_slack {
                frame
                    .rect
                    .y1
                    .max((page_h * 0.96).min(frame.rect.y1 + line_h * 2.0 + 8.0))
            } else {
                frame.rect.y1
            };
            for line in &wrapped {
                let single_cell_ok =
                    (style == "table_cell" || style == "table_header") && consumed == 0;
                if !single_cell_ok {
                    st.cursor_y = bump_cursor_past_collisions(
                        frame.page,
                        &frame.rect,
                        st.cursor_y,
                        line_h,
                        &placed_non_table_boxes,
                    );
                    if st.cursor_y + line_h > effective_frame_y1 + 0.05 {
                        break;
                    }
                }
                let line_indent = if !first_line_done { indent } else { 0.0 };
                let max_line_width = (frame.rect.width() - line_indent).max(1.0);
                let width = ctx.measurer.width(line, fs, &style);
                if width > max_line_width + 0.5 {
                    push_overflow(&mut overflow_units, &unit.unit_id);
                }
                let continues = consumed < wrapped.len() - 1;
                let plain = strip_rich_tags(line);
                let is_cjk_line = ctx.cjk && plain.chars().any(is_cjk);
                let mut justify = false;
                let mut char_spacing = 0.0f64;
                let mut justify_extra = 0.0f64;
                // Optical Hanging Punctuation: allow trailing full-width closing punctuation
                // to hang +0.25 em into the right margin so the vertical edge looks razor-straight.
                let hang_bonus = if is_cjk_line
                    && continues
                    && plain
                        .trim_end()
                        .chars()
                        .last()
                        .is_some_and(is_cjk_closing_punct)
                {
                    0.25 * fs
                } else {
                    0.0
                };
                let available = max_line_width + hang_bonus;
                if is_cjk_line
                    && (style == "body" || style == "caption")
                    && continues
                    && available > 0.0
                {
                    let extra = available - width;
                    // Count CLReq CJK-safe stretchable boundaries (never inside Latin/digit tokens).
                    let plain_chars: Vec<char> = parse_rich_segments(line)
                        .into_iter()
                        .filter(|(_, s, _)| s.is_none())
                        .flat_map(|(seg, _, _)| seg.chars().collect::<Vec<_>>())
                        .collect();
                    let slot_weight: f64 = plain_chars
                        .windows(2)
                        .map(|w| cjk_justify_slot_weight(w[0], w[1]))
                        .sum();
                    if slot_weight > 0.0 && extra > 0.0 && extra <= (0.28 * available).max(5.0 * fs)
                    {
                        let per_weight = extra / slot_weight;
                        if per_weight <= 0.30 * fs {
                            justify_extra = extra;
                            char_spacing = per_weight;
                            justify = true;
                        }
                    }
                }
                let mut x0 = frame.rect.x0 + line_indent;
                if style == "title" && title_centered && width <= frame.rect.width() {
                    x0 = frame.rect.x0 + ((frame.rect.width() - width) / 2.0).max(0.0);
                }
                let placed_rect = Rect::new(x0, st.cursor_y, x0 + width, st.cursor_y + line_h);
                if style != "table_cell" && style != "table_header" {
                    placed_non_table_boxes.push((frame.page, placed_rect));
                }
                lines.push(make_line(
                    ctx,
                    &unit.unit_id,
                    frame.page,
                    placed_rect,
                    line.clone(),
                    fs,
                    &style,
                    justify,
                    char_spacing,
                    justify_extra,
                ));
                st.cursor_y += line_h;
                consumed += 1;
                first_line_done = true;
            }
            if consumed == wrapped.len() {
                text = String::new();
                prev_placed_frame = Some(st.fi);
                st.cursor_y += after_gap;
                if anchor_stream {
                    let next_same_container = next_target_frame == Some(st.fi);
                    if !next_same_container {
                        if has_next_unit && st.fi + 1 < st.pool.len() {
                            st.fi += 1;
                            st.cursor_y = st.pool[st.fi].rect.y0;
                        } else if st.fi < st.pool.len() {
                            st.cursor_y = st.pool[st.fi].rect.y1;
                        }
                    }
                } else if st.fi < st.pool.len()
                    && st.pool[st.fi].column == -1
                    && st.fi + 1 < st.pool.len()
                {
                    st.advance(ctx, layout, anchor_stream);
                }
            } else {
                text = join_wrapped(&wrapped[consumed..]);
                if anchor_stream {
                    if anchor_slot_end.is_some_and(|end| st.fi < end) && st.fi + 1 < st.pool.len() {
                        st.fi += 1;
                        st.cursor_y = st.pool[st.fi].rect.y0;
                    } else {
                        push_overflow(&mut overflow_units, &unit.unit_id);
                        vertical_overflow = true;
                        break;
                    }
                } else if !st.advance(ctx, layout, anchor_stream) {
                    push_overflow(&mut overflow_units, &unit.unit_id);
                    vertical_overflow = true;
                    stop = true;
                    break;
                }
            }
        }
        if stop {
            break 'units;
        }
    }
    if !anchor_stream {
        balance_empty_twin_columns(&mut lines, &st.pool);
    }
    StreamOutput {
        lines,
        overflow_units,
        stop,
        vertical_overflow,
    }
}

/// LaTeX `\flushend`-style symmetry balancing for twin two-column body frames:
/// when a cross-column English paragraph translates into shorter Chinese that fits
/// completely inside the left column leaving its twin right column 100% empty,
/// split the lines evenly across both columns with aligned top edges.
fn balance_empty_twin_columns(lines: &mut [PlacedLine], pool: &[Frame]) {
    if pool.len() < 2 || lines.is_empty() {
        return;
    }
    for i in 0..pool.len() - 1 {
        let left = &pool[i];
        let right = &pool[i + 1];
        if left.page != right.page || left.column == -1 || right.column == -1 {
            continue;
        }
        // Must be side-by-side twin columns with matching top edge and column width.
        if left.rect.x1 >= right.rect.x0 - 4.0 {
            continue;
        }
        if (left.rect.y0 - right.rect.y0).abs() > 16.0 {
            continue;
        }
        if (left.rect.width() - right.rect.width()).abs() > 24.0 {
            continue;
        }
        let in_frame = |ln: &PlacedLine, f: &Frame| -> bool {
            ln.page == f.page
                && ln.rect.x0 >= f.rect.x0 - 4.0
                && ln.rect.x0 < f.rect.x1 + 4.0
                && ln.rect.y0 >= f.rect.y0 - 4.0
                && ln.rect.y0 <= f.rect.y1 + 4.0
        };
        let left_idxs: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter(|(_, ln)| in_frame(ln, left))
            .map(|(idx, _)| idx)
            .collect();
        let right_count = lines.iter().filter(|ln| in_frame(ln, right)).count();
        if left_idxs.len() < 6 || right_count > 0 {
            continue;
        }
        let mut split = left_idxs.len().div_ceil(2);
        // Never leave a dangling heading at the bottom of the left column.
        while split < left_idxs.len() && lines[left_idxs[split - 1]].style == "heading" {
            split += 1;
        }
        if split >= left_idxs.len() {
            continue;
        }
        let dx = right.rect.x0 - left.rect.x0;
        let first_move_y0 = lines[left_idxs[split]].rect.y0;
        let target_top_y0 = left.rect.y0.min(right.rect.y0);
        let dy = target_top_y0 - first_move_y0;
        for &idx in &left_idxs[split..] {
            let r = &mut lines[idx].rect;
            r.x0 += dx;
            r.x1 += dx;
            r.y0 += dy;
            r.y1 += dy;
        }
    }
}

fn typeset_units_inner(
    units: &[TranslationUnit],
    layout: &LayoutSkeleton,
    measurer: &mut Measurer,
    scale: f64,
    allow_extension: bool,
    cjk: bool,
) -> (TypesetResult, bool) {
    let mut role_by_id: HashMap<&str, &str> = HashMap::new();
    for b in &layout.blocks {
        role_by_id.insert(&b.block_id, &b.role);
    }
    let mut body_sizes: Vec<f64> = layout
        .blocks
        .iter()
        .filter(|b| role_in(&b.role, BODY_ROLES) && b.font_size > 0.0 && b.font_size.is_finite())
        .map(|b| b.font_size)
        .collect();
    let body_median = if body_sizes.is_empty() {
        10.0
    } else {
        body_sizes.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let n = body_sizes.len();
        if n % 2 == 1 {
            body_sizes[n / 2]
        } else {
            (body_sizes[n / 2 - 1] + body_sizes[n / 2]) / 2.0
        }
    };

    let frame_is_anchor = |f: &Frame| -> bool {
        !f.block_ids.is_empty()
            && f.block_ids.iter().all(|bid| {
                ANCHOR_ROLES.contains(&role_by_id.get(bid.as_str()).copied().unwrap_or("unknown"))
            })
    };
    let anchor_frames: Vec<Frame> = layout
        .frames
        .iter()
        .filter(|f| frame_is_anchor(f))
        .cloned()
        .collect();
    let raw_flow_frames: Vec<Frame> = layout
        .frames
        .iter()
        .filter(|f| !frame_is_anchor(f))
        .cloned()
        .collect();
    let flow_frames = merge_flow_frames(&raw_flow_frames, &anchor_frames, layout);
    let anchor_block_ids: HashSet<String> = anchor_frames
        .iter()
        .flat_map(|f| f.block_ids.iter().cloned())
        .collect();

    let anchor_units: Vec<&TranslationUnit> = units
        .iter()
        .filter(|u| is_anchor_unit(u, &anchor_block_ids))
        .collect();
    let flow_units: Vec<&TranslationUnit> = units
        .iter()
        .filter(|u| !is_anchor_unit(u, &anchor_block_ids))
        .collect();

    let use_raw_heading = heading_sizes_monotonic(units, body_median);
    let mut ctx = Ctx {
        measurer: Measurer::new(&measurer.typography),
        scale,
        allow_extension,
        cjk,
        body_median,
        use_raw_heading,
        ext_next: layout.page_count() + 1,
        extension_pages: Vec::new(),
        min_font_ratio: None,
        shrunken: HashSet::new(),
    };
    // Carry over the caller's width and glyph caches by moving them in (swap).
    ctx.measurer.cache = std::mem::take(&mut measurer.cache);
    ctx.measurer.glyph_cache = std::mem::take(&mut measurer.glyph_cache);

    let anchor = run_stream(&mut ctx, &anchor_units, &anchor_frames, layout, true, &[]);
    let anchor_boxes: Vec<(u32, Rect)> = anchor
        .lines
        .iter()
        .filter(|l| l.style != "table_cell" && l.style != "table_header")
        .map(|l| (l.page, l.rect))
        .collect();
    let flow = run_stream(
        &mut ctx,
        &flow_units,
        &flow_frames,
        layout,
        false,
        &anchor_boxes,
    );

    let shrunken_units = ctx.shrunken.len();
    let min_font_ratio = if anchor.lines.is_empty() && flow.lines.is_empty() {
        None
    } else {
        Some(ctx.min_font_ratio.unwrap_or(1.0))
    };
    measurer.cache = std::mem::take(&mut ctx.measurer.cache);
    measurer.glyph_cache = std::mem::take(&mut ctx.measurer.glyph_cache);

    let overflow_units = anchor.overflow_units.len() + flow.overflow_units.len();
    let needs_extension =
        flow.vertical_overflow || (anchor_frames.is_empty() && !anchor_units.is_empty());
    let mut frames = anchor_frames.clone();
    frames.extend(flow_frames.iter().cloned());
    let lines = [anchor.lines, flow.lines].concat();
    let rendered_unit_ids: HashSet<&str> = lines.iter().map(|l| l.unit_id.as_str()).collect();
    let mut rendered_block_ids: HashSet<String> = HashSet::new();
    for unit in units {
        if rendered_unit_ids.contains(unit.unit_id.as_str()) {
            for bid in &unit.block_ids {
                rendered_block_ids.insert(bid.clone());
            }
        }
    }
    (
        TypesetResult {
            lines,
            scale,
            extension_pages: ctx.extension_pages,
            overflow: overflow_units > 0 || anchor.stop || flow.stop,
            overflow_units,
            frames,
            min_font_ratio,
            shrunken_units,
            rendered_block_ids,
        },
        needs_extension,
    )
}

pub fn typeset_units(
    units: &[TranslationUnit],
    layout: &LayoutSkeleton,
    typography: &Typography,
    cjk: bool,
) -> Result<TypesetResult, String> {
    let mut measurer = Measurer::new(typography);
    Ok(typeset_units_inner(units, layout, &mut measurer, 1.0, false, cjk).0)
}

pub fn fit_typeset(
    units: &[TranslationUnit],
    layout: &LayoutSkeleton,
    typography: &Typography,
    cjk: bool,
) -> Result<TypesetResult, String> {
    let _ = typography.specs();
    let mut measurer = Measurer::new(typography);
    let mut last_result: Option<(TypesetResult, bool)> = None;
    for &scale in &FIT_SCALES {
        let (result, needs_extension) =
            typeset_units_inner(units, layout, &mut measurer, scale, false, cjk);
        if !result.overflow {
            return Ok(result);
        }
        last_result = Some((result, needs_extension));
    }
    if let Some((result, needs_extension)) = last_result {
        if !needs_extension {
            return Ok(result);
        }
    }
    Ok(typeset_units_inner(
        units,
        layout,
        &mut measurer,
        *FIT_SCALES.last().unwrap(),
        true,
        cjk,
    )
    .0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Block;

    fn dummy_typography() -> Typography {
        Typography {
            body_cjk: FontSpec::new("nonexistent-body-cjk.ttf"),
            heading_cjk: FontSpec::new("nonexistent-heading-cjk.ttf"),
            body_latin: None,
            heading_latin: None,
            fallback: None,
        }
    }

    #[test]
    fn ascii_kinsoku_attaches_after_cjk_without_splitting_decimals() {
        let toks: Vec<String> = tokenize("中文).").into_iter().map(|t| t.text).collect();
        assert_eq!(toks, vec!["中", "文)."]);

        let toks: Vec<String> = tokenize("中文,Next").into_iter().map(|t| t.text).collect();
        assert_eq!(toks, vec!["中", "文,", "Next"]);

        let toks: Vec<String> = tokenize("中文50%").into_iter().map(|t| t.text).collect();
        assert_eq!(toks, vec!["中", "文", "50%"]);

        let toks: Vec<String> = tokenize("中文%").into_iter().map(|t| t.text).collect();
        assert_eq!(toks, vec!["中", "文%"]);

        let toks: Vec<String> = tokenize("3.14 e.g.").into_iter().map(|t| t.text).collect();
        assert_eq!(toks, vec!["3.14", "e.g."]);
    }

    #[test]
    fn split_token_and_wrap_preserve_sup_sub_tags() {
        let typo = dummy_typography();
        let mut m = Measurer::new(&typo);
        let pieces = split_token("Superlongword<sub>ij</sub>tail", 35.0, 10.0, &mut m, "body");
        assert!(pieces.len() >= 2, "{pieces:?}");
        assert!(pieces.iter().any(|p| p.contains("<sub>")), "{pieces:?}");
        let joined: String = pieces.join("");
        assert_eq!(
            strip_rich_tags(&joined),
            "Superlongwordijtail",
            "pieces={pieces:?}"
        );
        for p in &pieces {
            assert_eq!(
                p.matches("<sub>").count(),
                p.matches("</sub>").count(),
                "unbalanced tags in {p:?}"
            );
        }

        let wrapped = wrap_text("AB<sup>123456</sup>CD", 28.0, 10.0, &mut m, "body", 0.0);
        assert!(wrapped.iter().any(|l| l.contains("<sup>")), "{wrapped:?}");
        assert!(wrapped
            .iter()
            .all(|l| l.matches("<sup>").count() == l.matches("</sup>").count()));
    }

    #[test]
    fn heading_hierarchy_monotonicity_fallback() {
        let h1_inv = TranslationUnit {
            unit_id: "h1".into(),
            kind: "heading".into(),
            role: "section_heading".into(),
            font_size: 12.0,
            heading_level: Some(1),
            ..Default::default()
        };
        let h2_inv = TranslationUnit {
            unit_id: "h2".into(),
            kind: "heading".into(),
            role: "subsection_heading".into(),
            font_size: 14.0,
            heading_level: Some(2),
            ..Default::default()
        };
        let inverted = vec![h1_inv.clone(), h2_inv.clone()];
        assert!(!heading_sizes_monotonic(&inverted, 10.0));
        let s1 = effective_font_size_with_mode(&h1_inv, 10.0, false);
        let s2 = effective_font_size_with_mode(&h2_inv, 10.0, false);
        assert!(s1 >= s2, "expected H1({s1}) >= H2({s2})");

        let h1_ok = TranslationUnit {
            font_size: 16.0,
            ..h1_inv
        };
        let h2_ok = TranslationUnit {
            font_size: 13.0,
            ..h2_inv
        };
        let monotonic = vec![h1_ok.clone(), h2_ok.clone()];
        assert!(heading_sizes_monotonic(&monotonic, 10.0));
        assert_eq!(effective_font_size_with_mode(&h1_ok, 10.0, true), 16.0);
        assert_eq!(effective_font_size_with_mode(&h2_ok, 10.0, true), 13.0);
    }

    #[test]
    fn font_floor_protects_title_and_cjk_body() {
        assert_eq!(cjk_min_font("title"), 10.0);
        assert!(unit_min_font("title", 18.0, 10.0, true) >= 10.0);
        assert!(unit_min_font("title", 18.0, 14.0, false) >= 12.6);
        assert_eq!(unit_min_font("body", 10.0, 10.0, true), 9.0);
        assert_eq!(unit_min_font("title", 8.0, 10.0, true), 8.0);
    }

    #[test]
    fn merge_flow_frames_respects_non_translatable_obstacles() {
        let f1 = Frame {
            frame_id: "f1".into(),
            page: 1,
            column: 0,
            rect: Rect::new(40.0, 100.0, 260.0, 140.0),
            order: 1,
            block_ids: vec!["b1".into()],
        };
        let f2 = Frame {
            frame_id: "f2".into(),
            page: 1,
            column: 0,
            rect: Rect::new(40.0, 160.0, 260.0, 200.0),
            order: 2,
            block_ids: vec!["b2".into()],
        };
        let layout = LayoutSkeleton {
            page_sizes: [(1, (595.0, 800.0))].into_iter().collect(),
            blocks: vec![Block {
                block_id: "obs".into(),
                page: 1,
                role: "unknown".into(),
                text: "Sidebar".into(),
                rect: Rect::new(50.0, 142.0, 200.0, 158.0),
                ..Default::default()
            }],
            ..Default::default()
        };
        let merged = merge_flow_frames(&[f1, f2], &[], &layout);
        assert_eq!(merged.len(), 2, "obstacle should block frame merge");
    }

    #[test]
    fn narrow_frame_reports_overflow_honestly() {
        let typo = dummy_typography();
        let layout = LayoutSkeleton {
            page_sizes: [(1, (595.0, 800.0))].into_iter().collect(),
            frames: vec![Frame {
                frame_id: "f1".into(),
                page: 1,
                column: 0,
                rect: Rect::new(10.0, 10.0, 12.0, 100.0),
                order: 1,
                block_ids: vec!["b1".into()],
            }],
            ..Default::default()
        };
        let units = vec![TranslationUnit {
            unit_id: "u1".into(),
            kind: "paragraph".into(),
            role: "body_paragraph".into(),
            block_ids: vec!["b1".into()],
            font_size: 10.0,
            target_text: "中".into(),
            ..Default::default()
        }];
        let res = typeset_units(&units, &layout, &typo, true).unwrap();
        assert!(res.overflow);
        assert_eq!(res.overflow_units, 1);
        assert!(!res.lines.is_empty());
        assert!(res.lines[0].rect.width() > 2.0);
    }

    #[test]
    fn multi_frame_caption_overflow_does_not_drop_subsequent_anchors() {
        let typo = dummy_typography();
        let layout = LayoutSkeleton {
            page_sizes: [(1, (595.0, 800.0))].into_iter().collect(),
            blocks: vec![
                Block {
                    block_id: "c1a".into(),
                    page: 1,
                    role: "figure_caption".into(),
                    rect: Rect::new(40.0, 100.0, 200.0, 118.0),
                    ..Default::default()
                },
                Block {
                    block_id: "c1b".into(),
                    page: 1,
                    role: "figure_caption".into(),
                    rect: Rect::new(40.0, 122.0, 200.0, 140.0),
                    ..Default::default()
                },
                Block {
                    block_id: "c2".into(),
                    page: 1,
                    role: "table_caption".into(),
                    rect: Rect::new(40.0, 200.0, 200.0, 260.0),
                    ..Default::default()
                },
            ],
            frames: vec![
                Frame {
                    frame_id: "f_c1a".into(),
                    page: 1,
                    column: -1,
                    rect: Rect::new(40.0, 100.0, 200.0, 118.0),
                    order: 1,
                    block_ids: vec!["c1a".into()],
                },
                Frame {
                    frame_id: "f_c1b".into(),
                    page: 1,
                    column: -1,
                    rect: Rect::new(40.0, 122.0, 200.0, 140.0),
                    order: 2,
                    block_ids: vec!["c1b".into()],
                },
                Frame {
                    frame_id: "f_c2".into(),
                    page: 1,
                    column: -1,
                    rect: Rect::new(40.0, 200.0, 200.0, 260.0),
                    order: 3,
                    block_ids: vec!["c2".into()],
                },
            ],
            ..Default::default()
        };
        let units = vec![
            TranslationUnit {
                unit_id: "cap_multi".into(),
                kind: "caption".into(),
                role: "figure_caption".into(),
                block_ids: vec!["c1a".into(), "c1b".into()],
                font_size: 10.0,
                target_text: "图一超长说明文字".repeat(30),
                ..Default::default()
            },
            TranslationUnit {
                unit_id: "cap_after".into(),
                kind: "caption".into(),
                role: "table_caption".into(),
                block_ids: vec!["c2".into()],
                font_size: 10.0,
                target_text: "表一：正常标题".into(),
                ..Default::default()
            },
        ];
        let res = typeset_units(&units, &layout, &typo, true).unwrap();
        assert!(res.overflow);
        assert_eq!(res.overflow_units, 1);
        let after_lines: Vec<_> = res
            .lines
            .iter()
            .filter(|l| l.unit_id == "cap_after")
            .collect();
        assert_eq!(after_lines.len(), 1, "subsequent anchor must still render");
        assert!(after_lines[0].rect.y0 >= 200.0 - 0.5);
        assert!(after_lines[0].rect.y1 <= 260.0 + 0.5);
        for l in res.lines.iter().filter(|l| l.unit_id == "cap_multi") {
            assert!(
                l.rect.y0 < 150.0,
                "overflowing multi-frame caption leaked into sibling slot: {:?}",
                l.rect
            );
        }
    }

    #[test]
    fn single_anchor_overflow_clamps_to_own_slot_without_stealing_sibling() {
        let typo = dummy_typography();
        let layout = LayoutSkeleton {
            page_sizes: [(1, (595.0, 800.0))].into_iter().collect(),
            blocks: vec![
                Block {
                    block_id: "c1".into(),
                    page: 1,
                    role: "figure_caption".into(),
                    rect: Rect::new(40.0, 100.0, 160.0, 118.0),
                    ..Default::default()
                },
                Block {
                    block_id: "c2".into(),
                    page: 1,
                    role: "table_caption".into(),
                    rect: Rect::new(40.0, 220.0, 240.0, 280.0),
                    ..Default::default()
                },
            ],
            frames: vec![
                Frame {
                    frame_id: "f_c1".into(),
                    page: 1,
                    column: -1,
                    rect: Rect::new(40.0, 100.0, 160.0, 118.0),
                    order: 1,
                    block_ids: vec!["c1".into()],
                },
                Frame {
                    frame_id: "f_c2".into(),
                    page: 1,
                    column: -1,
                    rect: Rect::new(40.0, 220.0, 240.0, 280.0),
                    order: 2,
                    block_ids: vec!["c2".into()],
                },
            ],
            ..Default::default()
        };
        let units = vec![
            TranslationUnit {
                unit_id: "cap1".into(),
                kind: "caption".into(),
                role: "figure_caption".into(),
                block_ids: vec!["c1".into()],
                font_size: 10.0,
                target_text: "很长的图注内容".repeat(25),
                ..Default::default()
            },
            TranslationUnit {
                unit_id: "cap2".into(),
                kind: "caption".into(),
                role: "table_caption".into(),
                block_ids: vec!["c2".into()],
                font_size: 10.0,
                target_text: "表二：独立标题".into(),
                ..Default::default()
            },
        ];
        let res = fit_typeset(&units, &layout, &typo, true).unwrap();
        assert!(res.overflow);
        assert_eq!(res.overflow_units, 1);
        assert!(
            res.extension_pages.is_empty(),
            "clamped anchor overflow must not allocate extension pages"
        );
        for l in res.lines.iter().filter(|l| l.unit_id == "cap1") {
            assert!(
                l.rect.y1 <= 118.5,
                "cap1 stole adjacent frame slot: {:?}",
                l.rect
            );
        }
        let cap2_lines: Vec<_> = res.lines.iter().filter(|l| l.unit_id == "cap2").collect();
        assert_eq!(cap2_lines.len(), 1);
        assert!(cap2_lines[0].rect.y0 >= 220.0 - 0.5);
        assert!(cap2_lines[0].rect.y1 <= 280.0 + 0.5);
    }

    #[test]
    fn horizontal_only_overflow_does_not_add_extension_pages() {
        let typo = dummy_typography();
        let layout = LayoutSkeleton {
            page_sizes: [(1, (595.0, 800.0))].into_iter().collect(),
            template_columns: vec![(10.0, 12.0)],
            template_top: 10.0,
            template_bottom: 200.0,
            frames: vec![Frame {
                frame_id: "f1".into(),
                page: 1,
                column: 0,
                rect: Rect::new(10.0, 10.0, 12.0, 200.0),
                order: 1,
                block_ids: vec!["b1".into()],
            }],
            ..Default::default()
        };
        let units = vec![TranslationUnit {
            unit_id: "u1".into(),
            kind: "paragraph".into(),
            role: "body_paragraph".into(),
            block_ids: vec!["b1".into()],
            font_size: 10.0,
            target_text: "中".into(),
            ..Default::default()
        }];
        let res = fit_typeset(&units, &layout, &typo, true).unwrap();
        assert!(res.overflow);
        assert_eq!(res.overflow_units, 1);
        assert!(
            res.extension_pages.is_empty(),
            "horizontal width overflow must not trigger extension pages, got {:?}",
            res.extension_pages
        );
    }

    #[test]
    fn font_preset_parse_and_aliases() {
        assert_eq!(FontPreset::default(), FontPreset::MediumSerif);
        for (raw, expected) in [
            ("medium_serif", FontPreset::MediumSerif),
            ("medium-serif", FontPreset::MediumSerif),
            ("zhongsong", FontPreset::MediumSerif),
            ("MEDIUM_SERIF", FontPreset::MediumSerif),
            ("editorial_serif", FontPreset::EditorialSerif),
            ("editorial-serif", FontPreset::EditorialSerif),
            ("noto_serif", FontPreset::EditorialSerif),
            ("classic_song", FontPreset::ClassicSong),
            ("classic-song", FontPreset::ClassicSong),
            ("simsun", FontPreset::ClassicSong),
            ("modern_sans", FontPreset::ModernSans),
            ("modern-sans", FontPreset::ModernSans),
            ("deng", FontPreset::ModernSans),
            ("sans", FontPreset::ModernSans),
        ] {
            assert_eq!(FontPreset::parse(raw).unwrap(), expected, "raw={raw}");
        }
        assert!(FontPreset::parse("unknown_preset").is_err());
        assert_eq!(FontPreset::MediumSerif.as_str(), "medium_serif");
        assert_eq!(FontPreset::EditorialSerif.as_str(), "editorial_serif");
        assert_eq!(FontPreset::ClassicSong.as_str(), "classic_song");
        assert_eq!(FontPreset::ModernSans.as_str(), "modern_sans");
    }

    #[test]
    fn font_preset_candidate_order_prefers_static_over_vf() {
        let medium = font_candidates_for(FontPreset::MediumSerif);
        let editorial = font_candidates_for(FontPreset::EditorialSerif);
        let classic = font_candidates_for(FontPreset::ClassicSong);
        let sans = font_candidates_for(FontPreset::ModernSans);

        let name = |p: &Path| p.file_name().unwrap().to_string_lossy().to_string();
        let pos = |list: &[PathBuf], target: &str| list.iter().position(|p| name(p) == target);

        if cfg!(windows) {
            assert_eq!(name(&medium[0]), "STZHONGS.TTF");
            assert_eq!(name(&classic[0]), "simsun.ttc");
            assert_eq!(name(&sans[0]), "Deng.ttf");
            let medium_heading = heading_candidates_for(FontPreset::MediumSerif);
            assert_eq!(name(&medium_heading[0]), "msyhbd.ttc");
            let sans_heading = heading_candidates_for(FontPreset::ModernSans);
            assert_eq!(name(&sans_heading[0]), "Dengb.ttf");
        }

        // Across all platforms, static Noto candidates precede -VF.ttf fallbacks.
        for (label, list, static_name, vf_name) in [
            (
                "editorial",
                &editorial,
                "NotoSerifSC-Regular.otf",
                "NotoSerifSC-VF.ttf",
            ),
            (
                "editorial-ttf",
                &editorial,
                "NotoSerifSC-Regular.ttf",
                "NotoSerifSC-VF.ttf",
            ),
            (
                "medium",
                &medium,
                "NotoSerifSC-Medium.otf",
                "NotoSerifSC-VF.ttf",
            ),
            ("sans", &sans, "NotoSansSC-Regular.otf", "NotoSansSC-VF.ttf"),
        ] {
            if let (Some(si), Some(vi)) = (pos(list, static_name), pos(list, vf_name)) {
                assert!(
                    si < vi,
                    "{label}: expected static {static_name} ({si}) before {vf_name} ({vi})"
                );
            }
        }
    }

    #[test]
    fn editorial_serif_uses_cached_static_before_system_and_vf() {
        let dir = std::env::temp_dir().join(format!(
            "paperforge-trans-font-preset-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let static_regular = dir.join("NotoSerifSC-Regular.ttf");
        let static_bold = dir.join("NotoSansSC-Bold.ttf");
        let vf_font = dir.join("NotoSerifSC-VF.ttf");
        std::fs::write(&static_regular, b"stub-static").unwrap();
        std::fs::write(&static_bold, b"stub-bold").unwrap();
        std::fs::write(&vf_font, b"stub-vf").unwrap();

        let prev_fonts_dir = std::env::var_os("PAPERFORGE_FONTS_DIR");
        let prev_font = std::env::var_os("PAPERFORGE_TRANS_FONT");
        let prev_preset = std::env::var_os("PAPERFORGE_TRANS_FONT_PRESET");
        std::env::set_var("PAPERFORGE_FONTS_DIR", &dir);
        std::env::remove_var("PAPERFORGE_TRANS_FONT");
        std::env::remove_var("PAPERFORGE_TRANS_FONT_PRESET");

        let resolved =
            resolve_typography_with_preset("zh", None, Some(FontPreset::EditorialSerif)).unwrap();
        assert_eq!(resolved.body_cjk.path, static_regular);
        assert_eq!(font_source(Some(&resolved.body_cjk)), Some("cache"));
        assert_ne!(
            resolved.heading_cjk.path, resolved.body_cjk.path,
            "preset without explicit --font must keep bold heading font"
        );

        let explicit =
            resolve_typography_with_preset("zh", Some(&vf_font), Some(FontPreset::EditorialSerif))
                .unwrap();
        assert_eq!(explicit.body_cjk.path, vf_font);
        assert_eq!(
            explicit.heading_cjk.path, vf_font,
            "explicit --font must force heading = body"
        );

        match prev_fonts_dir {
            Some(v) => std::env::set_var("PAPERFORGE_FONTS_DIR", v),
            None => std::env::remove_var("PAPERFORGE_FONTS_DIR"),
        }
        match prev_font {
            Some(v) => std::env::set_var("PAPERFORGE_TRANS_FONT", v),
            None => std::env::remove_var("PAPERFORGE_TRANS_FONT"),
        }
        match prev_preset {
            Some(v) => std::env::set_var("PAPERFORGE_TRANS_FONT_PRESET", v),
            None => std::env::remove_var("PAPERFORGE_TRANS_FONT_PRESET"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lone_trailing_reference_heading_does_not_spawn_extension_page() {
        let typo = dummy_typography();
        let layout = LayoutSkeleton {
            page_sizes: [(1, (595.0, 800.0))].into_iter().collect(),
            template_columns: vec![(40.0, 290.0), (305.0, 555.0)],
            template_top: 50.0,
            template_bottom: 744.0,
            blocks: vec![
                Block {
                    block_id: "b1".into(),
                    page: 1,
                    role: "body_paragraph".into(),
                    rect: Rect::new(305.0, 680.0, 555.0, 720.0),
                    font_size: 10.0,
                    ..Default::default()
                },
                Block {
                    block_id: "h_ref".into(),
                    page: 1,
                    role: "reference_heading".into(),
                    rect: Rect::new(305.0, 722.0, 555.0, 730.0),
                    font_size: 10.0,
                    ..Default::default()
                },
            ],
            frames: vec![
                Frame {
                    frame_id: "f1".into(),
                    page: 1,
                    column: 1,
                    rect: Rect::new(305.0, 680.0, 555.0, 720.0),
                    order: 1,
                    block_ids: vec!["b1".into()],
                },
                Frame {
                    frame_id: "f2".into(),
                    page: 1,
                    column: 1,
                    rect: Rect::new(305.0, 722.0, 555.0, 730.0),
                    order: 2,
                    block_ids: vec!["h_ref".into()],
                },
            ],
            ..Default::default()
        };
        let units = vec![
            TranslationUnit {
                unit_id: "u1".into(),
                kind: "paragraph".into(),
                role: "body_paragraph".into(),
                block_ids: vec!["b1".into()],
                font_size: 10.0,
                target_text: "本研究证实脉冲电磁场联合磁性纳米水凝胶可显著促进关节软骨缺损的修复。"
                    .into(),
                ..Default::default()
            },
            TranslationUnit {
                unit_id: "u_ref".into(),
                kind: "heading".into(),
                role: "reference_heading".into(),
                block_ids: vec!["h_ref".into()],
                font_size: 10.0,
                heading_level: Some(1),
                target_text: "参考文献".into(),
                ..Default::default()
            },
        ];
        let res = fit_typeset(&units, &layout, &typo, true).unwrap();
        assert!(
            res.extension_pages.is_empty(),
            "lone trailing reference_heading must not spawn extension page: {:?}",
            res.extension_pages
        );
        assert!(res
            .lines
            .iter()
            .any(|l| l.text.contains("参考文献") && l.page == 1));
    }

    #[test]
    fn page1_advanced_materials_typeset_lines_never_bleed_into_shaded_abstract_box() {
        let typo = dummy_typography();
        let bundle = crate::bundle::LoadedBundle {
            doc_id: "adv_mater_e2e".into(),
            page_sizes: [(1, (595.0, 842.0)), (2, (595.0, 842.0))]
                .into_iter()
                .collect(),
            blocks: vec![
                Block {
                    block_id: "p1_title".into(),
                    page: 1,
                    role: "paper_title".into(),
                    zone: "FRONTMATTER".into(),
                    text: "Single-Atom Catalysts for Energy Conversion".into(),
                    rect: Rect::new(42.0, 55.0, 553.0, 100.0),
                    reading_order: 1,
                    font_size: 18.0,
                    ..Default::default()
                },
                Block {
                    block_id: "p1_authors".into(),
                    page: 1,
                    role: "body_paragraph".into(),
                    zone: "body".into(),
                    text: "Wei Zhang,1,2 Li Chen,1* Kenji Tanaka,2 and David Smith3".into(),
                    rect: Rect::new(42.0, 108.0, 553.0, 132.0),
                    reading_order: 2,
                    font_size: 10.5,
                    ..Default::default()
                },
                Block {
                    block_id: "p1_abs".into(),
                    page: 1,
                    role: "abstract_body".into(),
                    zone: "body".into(),
                    text:
                        "Herein, we report a scalable synthesis of atomically dispersed catalysts."
                            .into(),
                    rect: Rect::new(42.0, 170.0, 310.0, 390.0),
                    reading_order: 3,
                    font_size: 9.5,
                    ..Default::default()
                },
                Block {
                    block_id: "p1_r1".into(),
                    page: 1,
                    role: "body_paragraph".into(),
                    zone: "body".into(),
                    text: "Clean energy conversion requires efficient and stable electrocatalysts."
                        .into(),
                    rect: Rect::new(272.0, 178.0, 553.0, 350.0),
                    reading_order: 4,
                    font_size: 10.0,
                    ..Default::default()
                },
                Block {
                    block_id: "p1_r2".into(),
                    page: 1,
                    role: "body_paragraph".into(),
                    zone: "body".into(),
                    text:
                        "Conventional noble-metal catalysts suffer from scarcity and degradation."
                            .into(),
                    rect: Rect::new(304.0, 360.0, 553.0, 620.0),
                    reading_order: 5,
                    font_size: 10.0,
                    ..Default::default()
                },
                Block {
                    block_id: "p2_l".into(),
                    page: 2,
                    role: "body_paragraph".into(),
                    zone: "body".into(),
                    text: "Page two left column establishing two-column template geometry.".into(),
                    rect: Rect::new(42.0, 70.0, 285.0, 320.0),
                    reading_order: 6,
                    font_size: 10.0,
                    ..Default::default()
                },
                Block {
                    block_id: "p2_r".into(),
                    page: 2,
                    role: "body_paragraph".into(),
                    zone: "body".into(),
                    text: "Page two right column establishing two-column template geometry.".into(),
                    rect: Rect::new(304.0, 70.0, 553.0, 320.0),
                    reading_order: 7,
                    font_size: 10.0,
                    ..Default::default()
                },
            ],
            floats: vec![],
            warnings: vec![],
        };

        let layout = crate::layout::build_layout(&bundle);
        let mut units = crate::units::build_units(&layout);
        // Author roster must be excluded from translation units.
        assert!(units
            .iter()
            .all(|u| !u.block_ids.iter().any(|id| id == "p1_authors")));

        for u in &mut units {
            u.target_text = if u.block_ids.iter().any(|id| id == "p1_title") {
                "用于能量转换的单原子催化剂".into()
            } else if u.block_ids.iter().any(|id| id == "p1_abs") {
                "本文报道了一种可扩展的原子分散催化剂合成方法，在苛刻电化学条件下表现出优异的活性与长期稳定性，为下一代清洁能源器件提供了新思路。".into()
            } else {
                "清洁能源转换亟需高效且稳定的电催化剂，传统贵金属催化剂受限于储量稀缺与长期循环衰减，因此开发原子级分散过渡金属体系具有重要意义。".into()
            };
        }

        let res = fit_typeset(&units, &layout, &typo, true).unwrap();
        let abs_unit_id = units
            .iter()
            .find(|u| u.block_ids.iter().any(|id| id == "p1_abs"))
            .unwrap()
            .unit_id
            .clone();
        let r1_unit_id = units
            .iter()
            .find(|u| u.block_ids.iter().any(|id| id == "p1_r1"))
            .unwrap()
            .unit_id
            .clone();

        let abs_lines: Vec<&PlacedLine> = res
            .lines
            .iter()
            .filter(|l| l.page == 1 && l.unit_id == abs_unit_id)
            .collect();
        let right_lines: Vec<&PlacedLine> = res
            .lines
            .iter()
            .filter(|l| l.page == 1 && l.unit_id == r1_unit_id)
            .collect();
        assert!(!abs_lines.is_empty(), "abstract box must render lines");
        assert!(!right_lines.is_empty(), "right column must render lines");

        let abs_frame = layout
            .frames
            .iter()
            .find(|f| f.block_ids.contains(&"p1_abs".to_string()))
            .unwrap();
        let abs_max_x1 = abs_lines
            .iter()
            .map(|l| l.rect.x1)
            .fold(f64::NEG_INFINITY, f64::max);
        let right_min_x0 = right_lines
            .iter()
            .map(|l| l.rect.x0)
            .fold(f64::INFINITY, f64::min);

        assert!(
            abs_max_x1 + 3.0 <= right_min_x0,
            "abstract lines (max x1={abs_max_x1}) bled into right-column lines (min x0={right_min_x0})"
        );
        for al in &abs_lines {
            assert!(
                al.rect.y1 <= abs_frame.rect.y1 + 0.5,
                "abstract line {:?} vertically overflowed frame {:?}",
                al.rect,
                abs_frame.rect
            );
            for rl in &right_lines {
                let ov_x = al.rect.horizontal_overlap(&rl.rect);
                let ov_y = al.rect.vertical_overlap(&rl.rect);
                assert!(
                    ov_x <= 0.0 || ov_y <= 0.0,
                    "2D line collision between abstract {:?} and right column {:?}",
                    al.rect,
                    rl.rect
                );
            }
        }
    }
}
