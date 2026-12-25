//! Translation provider protocol, deterministic mock, OpenAI-compatible
//! client and content-addressed cache. Faithful port of
//! `src/paperforge_trans/translate.py`.

use crate::mathrich::{normalize_inline_latex, protect_math, restore_math_with_count};
use crate::models::{role_in, TranslationUnit, HEADING_ROLES};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, LazyLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const CANCELLED_MARKER: &str = "translation cancelled";

thread_local! {
    /// Mirror of the caller's cancellation flag for provider retry loops.
    /// `translate_units` sets it (it receives only `&AtomicBool`, which cannot
    /// be handed to the provider trait), and workers re-set it per task.
    static THREAD_CANCEL: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

fn set_thread_cancel(flag: Option<Arc<AtomicBool>>) {
    THREAD_CANCEL.with(|cell| *cell.borrow_mut() = flag);
}

fn thread_cancelled() -> bool {
    THREAD_CANCEL.with(|cell| {
        cell.borrow()
            .as_ref()
            .map(|flag| flag.load(Ordering::Relaxed))
            .unwrap_or(false)
    })
}

fn check_cancel(cancel: Option<&AtomicBool>) -> Result<(), String> {
    if cancel
        .map(|flag| flag.load(Ordering::Relaxed))
        .unwrap_or(false)
    {
        Err(CANCELLED_MARKER.to_string())
    } else {
        Ok(())
    }
}

fn lang_name(code: &str) -> String {
    match code.to_lowercase().as_str() {
        "zh" | "zh-cn" => "Simplified Chinese".to_string(),
        "en" => "English".to_string(),
        "ja" => "Japanese".to_string(),
        "ko" => "Korean".to_string(),
        "fr" => "French".to_string(),
        "de" => "German".to_string(),
        "es" => "Spanish".to_string(),
        _ => code.to_string(),
    }
}

fn is_zh_target(target_lang: &str) -> bool {
    target_lang.to_lowercase().starts_with("zh")
}

fn to_simplified_chinese(text: &str) -> String {
    if text.is_empty() {
        return text.to_string();
    }
    static NEWLINE_RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[ \t]*\r?\n[ \t]*").unwrap());
    let converted = zhconv::zhconv(text, zhconv::Variant::ZhCN);
    NEWLINE_RE.replace_all(&converted, " ").trim().to_string()
}

fn char_count(text: &str) -> usize {
    text.chars().count()
}

fn trunc_chars(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// Translation provider protocol.
pub trait TranslationProvider: Send + Sync {
    fn name(&self) -> String;
    fn translate(
        &self,
        units: &[TranslationUnit],
        source_lang: &str,
        target_lang: &str,
        glossary: &BTreeMap<String, String>,
    ) -> Result<Vec<String>, String>;
}

/// Deterministic provider for smoke tests and offline pipeline checks.
#[derive(Clone, Default, Debug)]
pub struct MockProvider;

impl TranslationProvider for MockProvider {
    fn name(&self) -> String {
        "mock".to_string()
    }

    fn translate(
        &self,
        units: &[TranslationUnit],
        _source_lang: &str,
        target_lang: &str,
        glossary: &BTreeMap<String, String>,
    ) -> Result<Vec<String>, String> {
        static P_OPEN_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<p>").unwrap());
        let marker = if target_lang.to_lowercase().starts_with("zh") {
            "【模拟译文】"
        } else {
            "[mock] "
        };
        let mut out = Vec::with_capacity(units.len());
        for unit in units {
            let mut text = unit.text.clone();
            for (src, dst) in glossary {
                text = text.replace(src.as_str(), dst.as_str());
            }
            if text.contains("<p>") {
                let replacement = format!("<p>{marker}");
                out.push(
                    P_OPEN_RE
                        .replace_all(&text, regex::NoExpand(replacement.as_str()))
                        .into_owned(),
                );
            } else {
                out.push(format!("{marker}{text}"));
            }
        }
        Ok(out)
    }
}

const SYSTEM_PROMPT_TEMPLATE: &str = "You are a professional academic translator. Translate the user's text from {source} to {target}. Output ONLY the translation with no commentary. Use formal academic prose. Preserve LaTeX/math expressions, citation markers, numbers, symbols, URLs and figure/table references exactly. Keep inline <p>...</p>, <sup>...</sup> and <sub>...</sub> tags exactly as given. Do not summarize or omit content. For Simplified Chinese targets use Simplified Chinese characters only.";

fn role_instruction(unit: &TranslationUnit, target_lang: &str) -> String {
    static CAPTION_LABEL_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^\s*(?:fig(?:ure)?\.?|table|图|表)\s*[A-Za-z0-9一二三四五六七八九十]+")
            .unwrap()
    });
    let zh = is_zh_target(target_lang);
    let role = unit.role.as_str();
    let kind = unit.kind.as_str();
    if kind == "title" || role == "paper_title" {
        if zh {
            return "这是一篇学术论文的标题。逐词直译，保留所有实词，不要意译或省略。不要添加书名号或句末句号，保留专有名词和缩写，只输出中文标题。".to_string();
        }
        return "This is an academic paper title. Translate every word completely and accurately into a concise academic title; do not paraphrase, summarize or omit meaning; do not add quotes or a final period; preserve proper nouns and acronyms; output only the title.".to_string();
    }
    if kind == "heading" || role_in(role, HEADING_ROLES) {
        if zh {
            return "这是一段章节标题。请翻译为简洁的中文章节标题，保留编号、层级和缩写，不添加句末句号，只输出标题译文。".to_string();
        }
        return "This is a section heading. Translate it into a concise heading; preserve numbering, hierarchy and acronyms; no final period; output only the heading.".to_string();
    }
    if kind == "caption" || matches!(role, "figure_caption" | "table_caption") {
        let has_label = CAPTION_LABEL_RE.is_match(&unit.text);
        if zh {
            let label_hint = if unit.caption_label.is_empty() {
                String::new()
            } else {
                format!("该图注/表注属于 {}。", unit.caption_label)
            };
            if has_label {
                return format!(
                    "这是一段图注或表注。请翻译为简洁准确的中文图注，保留“Fig. 1 |”“Table 1 |”这类开头标签（可译为“图1 |”“表1 |”），保留分图标号 a/b/c、数学符号、引用标记和数字；只输出图注译文。{label_hint}"
                );
            }
            return format!(
                "这是一段图注或表注的续写内容，原文没有图号或表号。不要自行添加“图1”“表1”等编号或标签，直接翻译续写内容，保留分图标号 a/b/c、数学符号、引用标记和数字；只输出译文。{label_hint}"
            );
        }
        let label_hint = if unit.caption_label.is_empty() {
            String::new()
        } else {
            format!(" This caption belongs to {}.", unit.caption_label)
        };
        if has_label {
            return format!(
                "This is a figure/table caption. Translate it into a concise accurate caption; preserve the leading label such as 'Fig. 1 |', panel letters a/b/c, math symbols, citations and numbers; output only the caption.{label_hint}"
            );
        }
        return format!(
            "This is a continuation of a figure/table caption with no label in the source. Do not invent 'Fig. 1' or 'Table 1' labels; translate the continuation, preserving panel letters a/b/c, math symbols, citations and numbers; output only the translation.{label_hint}"
        );
    }
    if role == "abstract_body" {
        if zh {
            return "这是一篇论文的摘要正文。请翻译为规范、连贯的中文学术摘要，保持术语前后一致，严格保留数字、公式、引用标记和 URL，只输出译文。".to_string();
        }
        return "This is the paper abstract. Translate it into formal coherent academic prose; keep terminology consistent; preserve numbers, formulas, citations and URLs; output only the translation.".to_string();
    }
    if role == "footnote" {
        if zh {
            return "这是一段脚注。请翻译为简洁准确的中文脚注，保留数字和符号，只输出译文。"
                .to_string();
        }
        return "This is a footnote. Translate it into a concise footnote; preserve numbers and symbols; output only the translation.".to_string();
    }
    if zh {
        return "这是一篇论文的正文。请将下面文本翻译为连贯、规范的简体中文，保持术语前后一致、逻辑衔接自然；严格保留数字、公式、引用标记和 URL；只输出译文，不要解释。".to_string();
    }
    "This is academic body text. Translate it into coherent formal prose; keep terminology consistent; preserve numbers, formulas, citations and URLs; output only the translation.".to_string()
}

fn build_user_content(
    unit: &TranslationUnit,
    target_lang: &str,
    glossary: &BTreeMap<String, String>,
) -> String {
    static MATH_TOKEN_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"⟦MATH\d+⟧").unwrap());
    let zh = is_zh_target(target_lang);
    let mut instruction = role_instruction(unit, target_lang);
    if zh {
        instruction += " 必须使用简体中文（中国大陆规范汉字），不得使用繁体字。";
    }
    let lower = unit.text.to_lowercase();
    if lower.contains("<p>") {
        instruction += if zh {
            "输入和输出中每个 <p>...</p> 对应一个段落，必须一一对应保留 <p> 标签，不得合并或拆分段落。"
        } else {
            " Preserve each <p>...</p> tag one-to-one; do not merge or split paragraphs."
        };
    }
    if lower.contains("<sup>") || lower.contains("<sub>") {
        instruction += if zh {
            "严格保留文中的 <sup>...</sup> 与 <sub>...</sub> 标签及其中的内容。"
        } else {
            " Keep every <sup>...</sup> and <sub>...</sub> tag and its content exactly."
        };
    }
    if unit.text.contains('⟦') {
        let mut markers: Vec<String> = Vec::new();
        for found in MATH_TOKEN_RE.find_iter(&unit.text) {
            let text = found.as_str().to_string();
            if !markers.contains(&text) {
                markers.push(text);
            }
        }
        let listed = if markers.is_empty() {
            "⟦MATH0⟧".to_string()
        } else {
            markers
                .iter()
                .take(6)
                .cloned()
                .collect::<Vec<_>>()
                .join("、")
        };
        instruction += &if zh {
            format!(
                " 文中的公式占位符 {listed} 必须原样保留（包括符号与编号），不要翻译、改写、删除或调整顺序。"
            )
        } else {
            format!(
                " Formula placeholders {listed} must be kept verbatim (symbols and numbers); do not translate, rewrite, delete or reorder them."
            )
        };
    }
    if !unit.context.is_empty() {
        if zh {
            instruction += &format!(
                " 当前章节为「{}」，仅供术语与风格参考，不要输出章节名。",
                unit.context
            );
        } else {
            instruction += &format!(
                " Section context is '{}' for terminology/style only; do not output it.",
                unit.context
            );
        }
    }
    if !glossary.is_empty() {
        let terms = glossary
            .iter()
            .map(|(k, v)| format!("- {k} => {v}"))
            .collect::<Vec<_>>()
            .join("\n");
        if zh {
            instruction += &format!("\n\n术语表（必须遵循）：\n{terms}");
        } else {
            instruction += &format!("\n\nGlossary (must follow):\n{terms}");
        }
    }
    format!("{instruction}\n\n{}", unit.text)
}

const PROMPT_LEAK_MARKERS: &[&str] = &[
    "这是一篇论文的正文",
    "这是一篇学术论文的标题",
    "这是一篇论文的摘要",
    "这是一段图注",
    "这是一段脚注",
    "请将下面文本翻译",
    "请将其翻译",
    "请将其翻译为",
    "请翻译为",
    "保持术语前后一致",
    "严格保留数字",
    "严格保留公式",
    "严格保留文中",
    "只输出译文",
    "仅输出译文",
    "只输出标题",
    "只输出图注",
    "不要输出章节名",
    "属于一篇论文",
    "术语表（必须遵循）",
    "当前章节为",
    "This is academic body text",
    "This is an academic paper title",
    "This is a figure/table caption",
    "This is a footnote",
    "Translate the user's text",
    "Translate the following",
    "Output ONLY the translation",
    "Keep terminology consistent",
    "preserve numbers, formulas",
    "must be kept verbatim",
    "Do not summarize or omit content",
    "Section context is",
];

fn leak_patterns() -> &'static [Regex] {
    static PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        [
            r"(?:请|将).{0,24}(?:翻译为|翻译成|译成).{0,32}(?:中文|英文|学术|规范|连贯)",
            r"(?:保持|确保).{0,12}术语.{0,12}(?:一致|统一)",
            r"(?:严格)?保留.{0,24}(?:数字|公式|引用|URL|标记)",
            r"(?:只|仅)输出.{0,8}(?:译文|翻译|标题|图注|中文)",
            r"(?:这种|该|本)?(?:摘要|正文|标题|图注|脚注).{0,16}属于一篇论文",
            r"(?i)\b(?:translate|output)\b.{0,40}\b(?:only|following|translation)\b",
        ]
        .iter()
        .map(|pattern| Regex::new(pattern).unwrap())
        .collect()
    });
    &PATTERNS
}

fn looks_like_prompt_leak(text: &str) -> bool {
    if PROMPT_LEAK_MARKERS
        .iter()
        .any(|marker| text.contains(marker))
    {
        return true;
    }
    leak_patterns().iter().any(|pattern| pattern.is_match(text))
}

/// Python `str.splitlines()` boundaries.
fn py_splitlines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\n' | '\r' => {
                if ch == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                lines.push(std::mem::take(&mut current));
            }
            '\u{b}' | '\u{c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}'
            | '\u{2029}' => {
                lines.push(std::mem::take(&mut current));
            }
            _ => current.push(ch),
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

fn strip_prompt_leak(text: &str) -> String {
    let all_lines = py_splitlines(text);
    let lines: Vec<&str> = all_lines
        .iter()
        .filter(|line| !looks_like_prompt_leak(line))
        .map(|line| line.as_str())
        .collect();
    let cleaned = lines.join("\n").trim().to_string();
    if looks_like_prompt_leak(&cleaned) {
        String::new()
    } else {
        cleaned
    }
}

fn clean_unit_output(raw: &str, source_text: &str) -> String {
    static P_TAG_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)</?p[^>]*>").unwrap());
    static ZH_CONTEXT_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?s)^当前章节(?:/上下文|为)?[：:「 ].*?不要输出章节名[。.\n「」]*\s*").unwrap()
    });
    static EN_CONTEXT_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?is)^Section context[^\n]*?(?:output it[^\n]*?\n\s*|\n\s*)").unwrap()
    });
    static SUP_ORPHAN_RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)<sup>\s*[0-9,，、–\-–—\s]+\s*</sup>").unwrap());
    static SUP_TAG_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)</?sup>").unwrap());
    static SUB_TAG_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)</?sub>").unwrap());

    let text = strip_think_artifacts(raw);
    let text = P_TAG_RE.replace_all(&text, "").trim().to_string();
    let text = ZH_CONTEXT_RE.replace(&text, "").into_owned();
    let mut text = EN_CONTEXT_RE.replace(&text, "").into_owned();
    let source_lower = source_text.to_lowercase();
    if !source_lower.contains("<sup>") {
        text = SUP_ORPHAN_RE.replace_all(&text, "").into_owned();
        text = SUP_TAG_RE.replace_all(&text, "").into_owned();
    }
    if !source_lower.contains("<sub>") {
        text = SUB_TAG_RE.replace_all(&text, "").into_owned();
    }
    let mut text = text.trim().to_string();
    let mut text_chars = text.chars();
    if char_count(&text) > 1 {
        if let Some(first) = text_chars.next() {
            if first == '/' || first == '／' {
                text = text.trim_start_matches(['/', '／', ' ']).trim().to_string();
            }
        }
    }
    if has_en_zh_duplication(source_text, &text) {
        let deduped = strip_verbatim_en_prefix(source_text, &text);
        if !deduped.is_empty() {
            text = deduped;
        }
    }
    if looks_like_prompt_leak(&text) {
        let stripped = strip_prompt_leak(&text);
        if !stripped.is_empty() {
            return stripped;
        }
        let source_stripped = source_text.trim();
        return if source_stripped.is_empty() {
            String::new()
        } else {
            source_stripped.to_string()
        };
    }
    text
}

fn env_f64(key: &str, default: f64) -> f64 {
    std::env::var(key)
        .ok()
        .and_then(|value| value.parse::<f64>().ok())
        .unwrap_or(default)
}

fn env_i64(key: &str, default: i64) -> i64 {
    std::env::var(key)
        .ok()
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(default)
}

pub(crate) fn safe_duration_secs(seconds: f64, fallback: f64, max_secs: f64) -> Duration {
    let cap = if max_secs.is_finite() && max_secs > 0.0 {
        max_secs
    } else {
        600.0
    };
    let base = if seconds.is_finite() && seconds >= 0.0 {
        seconds
    } else if fallback.is_finite() && fallback >= 0.0 {
        fallback
    } else {
        0.0
    };
    Duration::from_secs_f64(base.min(cap))
}

fn default_timeout() -> Duration {
    safe_duration_secs(env_f64("PAPERFORGE_TRANS_TIMEOUT", 90.0), 90.0, 3600.0)
}

/// OpenAI-compatible chat client; Ollama's native `/api/chat` and `/v1` endpoints work directly.
#[derive(Clone, Debug)]
pub struct OpenAICompatProvider {
    pub api_key: String,
    pub base_url: String,
    pub model: String,
    pub timeout: Duration,
    /// When true, prefer Ollama's native `/api/chat` with `"think": false`
    /// (falling back to `/v1/chat/completions` with `"reasoning_effort": "none"`).
    pub is_ollama: bool,
    /// Optional cancellation flag consulted during HTTP retries.
    pub cancel: Option<Arc<AtomicBool>>,
    client: Option<reqwest::blocking::Client>,
}

fn strip_think_artifacts(text: &str) -> String {
    static THINK_BLOCK_RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?is)<think>.*?</think>").unwrap());
    static THINK_UNCLOSED_RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?is)<think>.*$").unwrap());
    static THINK_CLOSE_RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)</?think>").unwrap());
    static SLASH_THINK_RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)(?:^|\s+)/(?:no_)?think\b").unwrap());
    static MULTI_SPACE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[ \t]{2,}").unwrap());

    let s = THINK_BLOCK_RE.replace_all(text, " ");
    let s = THINK_UNCLOSED_RE.replace_all(&s, " ");
    let s = THINK_CLOSE_RE.replace_all(&s, " ");
    let s = SLASH_THINK_RE.replace_all(&s, " ");
    MULTI_SPACE_RE.replace_all(s.trim(), " ").trim().to_string()
}

fn is_cjk_char(ch: char) -> bool {
    ('\u{3400}'..='\u{4dbf}').contains(&ch)
        || ('\u{4e00}'..='\u{9fff}').contains(&ch)
        || ('\u{f900}'..='\u{faff}').contains(&ch)
}

fn alnum_lower(text: &str) -> String {
    text.chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .map(|ch| ch.to_ascii_lowercase())
        .collect()
}

/// Detect when a small/reasoning model echoed the English source verbatim before
/// appending the Chinese translation (e.g. Qwen3 Sec 2.10 EN+ZH duplication).
fn has_en_zh_duplication(source: &str, target: &str) -> bool {
    let src_alpha = source.chars().filter(|c| c.is_ascii_alphabetic()).count();
    if src_alpha < 40 {
        return false;
    }
    let tgt_cjk = target.chars().filter(|&c| is_cjk_char(c)).count();
    if tgt_cjk < 12 {
        return false;
    }
    let Some(first_cjk_byte) = target
        .char_indices()
        .find(|&(_, c)| is_cjk_char(c))
        .map(|(i, _)| i)
    else {
        return false;
    };
    let leading = &target[..first_cjk_byte];
    let lead_alpha = leading.chars().filter(|c| c.is_ascii_alphabetic()).count();
    if lead_alpha < 45 {
        return false;
    }
    let src_norm = alnum_lower(source);
    let lead_norm = alnum_lower(leading);
    let probe: String = src_norm.chars().take(24).collect();
    if probe.len() >= 20 && lead_norm.contains(&probe) {
        return true;
    }
    lead_alpha >= 80 && (lead_alpha as f64) / (src_alpha as f64) >= 0.45
}

fn strip_verbatim_en_prefix(source: &str, target: &str) -> String {
    if !has_en_zh_duplication(source, target) {
        return target.to_string();
    }
    // Prefer splitting at a newline before the Chinese translation starts.
    let lines = py_splitlines(target);
    if lines.len() >= 2 {
        if let Some(first_zh_line) = lines
            .iter()
            .position(|line| line.chars().filter(|&c| is_cjk_char(c)).count() >= 4)
        {
            if first_zh_line > 0 {
                let tail = lines[first_zh_line..].join("\n").trim().to_string();
                if tail.chars().filter(|&c| is_cjk_char(c)).count() >= 10 {
                    return tail;
                }
            }
        }
    }
    // Otherwise split at the sentence/delimiter boundary immediately preceding the first CJK char.
    let Some(first_cjk_byte) = target
        .char_indices()
        .find(|&(_, c)| is_cjk_char(c))
        .map(|(i, _)| i)
    else {
        return target.to_string();
    };
    let prefix = &target[..first_cjk_byte];
    let cut = prefix
        .rfind(['\n', '。', '!', '?'])
        .or_else(|| prefix.rfind(". "))
        .or_else(|| prefix.rfind(')'))
        .map(|i| i + 1)
        .unwrap_or(first_cjk_byte);
    let candidate = target[cut..]
        .trim_start_matches(|c: char| {
            c.is_whitespace() || matches!(c, '/' | '%' | '-' | '—' | ':' | '：' | '.')
        })
        .trim();
    if candidate.chars().filter(|&c| is_cjk_char(c)).count() >= 10 {
        candidate.to_string()
    } else {
        target[first_cjk_byte..].trim().to_string()
    }
}

/// Guard against small reasoning models hallucinating multi-sentence prose inside
/// short headings, paper titles, or table header cells.
fn is_hallucinated_length(unit: &TranslationUnit, target: &str, target_lang: &str) -> bool {
    if !is_zh_target(target_lang) {
        return false;
    }
    let src_plain = plain_tags(&unit.text);
    let tgt_plain = plain_tags(target);
    let src_len = src_plain.chars().count();
    let tgt_len = tgt_plain.chars().count();
    let short_structural = matches!(unit.kind.as_str(), "heading" | "title" | "table_cell")
        || matches!(unit.role.as_str(), "table_cell" | "paper_title")
        || src_len <= 60;
    if !short_structural || src_len == 0 {
        return false;
    }
    let max_allowed = ((src_len as f64) * 2.2).max(src_len as f64 + 18.0).ceil() as usize;
    tgt_len >= 32 && tgt_len > max_allowed
}

fn is_ollama_base_url(url: &str) -> bool {
    let trimmed = url.trim().to_ascii_lowercase();
    let after_scheme = trimmed
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(&trimmed);
    let authority = after_scheme
        .split('/')
        .next()
        .unwrap_or("")
        .split('?')
        .next()
        .unwrap_or("");
    authority.ends_with(":11434") || authority.contains("ollama")
}

fn ollama_native_chat_url(base_url: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    let root = trimmed
        .strip_suffix("/v1/chat/completions")
        .or_else(|| trimmed.strip_suffix("/chat/completions"))
        .or_else(|| trimmed.strip_suffix("/v1"))
        .or_else(|| trimmed.strip_suffix("/api/chat"))
        .unwrap_or(trimmed);
    format!("{root}/api/chat")
}

fn is_reasoning_model(model: &str) -> bool {
    let lower = model.trim().to_ascii_lowercase();
    lower.contains("qwen3")
        || lower.contains("deepseek-r1")
        || lower.contains("qwq")
        || lower.contains("gpt-oss")
        || lower.contains("thinking")
        || lower.contains("reasoner")
        || lower.starts_with("o1")
        || lower.starts_with("o3")
        || lower.starts_with("o4")
}

fn is_loopback_base_url(url: &str) -> bool {
    let trimmed = url.trim();
    let after_scheme = trimmed
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(trimmed);
    let authority = after_scheme
        .split('/')
        .next()
        .unwrap_or("")
        .split('?')
        .next()
        .unwrap_or("");
    let host = if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    matches!(
        host.trim().to_ascii_lowercase().as_str(),
        "localhost" | "127.0.0.1" | "::1" | "0.0.0.0"
    )
}

fn build_http_client(
    base_url: &str,
    timeout: Duration,
) -> Result<reqwest::blocking::Client, reqwest::Error> {
    let mut builder = reqwest::blocking::Client::builder().timeout(timeout);
    if is_loopback_base_url(base_url) {
        builder = builder.no_proxy();
    }
    builder.build()
}

impl OpenAICompatProvider {
    pub fn new(
        api_key: impl Into<String>,
        base_url: impl Into<String>,
        model: impl Into<String>,
        timeout: Option<Duration>,
    ) -> Self {
        let mut base_url = base_url.into().trim_end_matches('/').to_string();
        if let Some(stripped) = base_url.strip_suffix("/chat/completions") {
            base_url = stripped.to_string();
        }
        let resolved_timeout = timeout
            .filter(|duration| !duration.is_zero())
            .unwrap_or_else(default_timeout);
        let is_ollama = is_ollama_base_url(&base_url);
        let client = build_http_client(&base_url, resolved_timeout).ok();
        Self {
            api_key: api_key.into(),
            base_url,
            model: model.into(),
            timeout: resolved_timeout,
            is_ollama,
            cancel: None,
            client,
        }
    }

    pub fn from_env() -> Self {
        Self::new(
            std::env::var("PAPERFORGE_TRANS_API_KEY")
                .ok()
                .filter(|value| !value.is_empty())
                .or_else(|| std::env::var("OPENAI_API_KEY").ok())
                .unwrap_or_default(),
            std::env::var("PAPERFORGE_TRANS_BASE_URL")
                .ok()
                .filter(|value| !value.is_empty())
                .or_else(|| std::env::var("OPENAI_BASE_URL").ok())
                .unwrap_or_else(|| "https://api.openai.com/v1".to_string()),
            std::env::var("PAPERFORGE_TRANS_MODEL")
                .ok()
                .filter(|value| !value.is_empty())
                .or_else(|| std::env::var("OPENAI_MODEL").ok())
                .unwrap_or_else(|| "gpt-4o-mini".to_string()),
            None,
        )
    }

    fn cancelled(&self) -> bool {
        thread_cancelled()
            || self
                .cancel
                .as_ref()
                .map(|flag| flag.load(Ordering::Relaxed))
                .unwrap_or(false)
    }

    fn translate_one(
        &self,
        unit: &TranslationUnit,
        source_lang: &str,
        target_lang: &str,
        glossary: &BTreeMap<String, String>,
    ) -> Result<String, String> {
        static MATH_TOKEN_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"⟦MATH\d+⟧").unwrap());
        let src_name = lang_name(source_lang);
        let dst_name = lang_name(target_lang);
        let content = build_user_content(unit, target_lang, glossary);
        let max_tokens: i64 = match std::env::var("PAPERFORGE_TRANS_MAX_TOKENS") {
            Ok(value) => value
                .parse::<i64>()
                .map_err(|err| format!("invalid translation generation setting: {err}"))?
                .max(1),
            Err(_) => 4096,
        };
        let temperature: f64 = match std::env::var("PAPERFORGE_TRANS_TEMPERATURE") {
            Ok(value) => value
                .parse()
                .map_err(|err| format!("invalid translation generation setting: {err}"))?,
            Err(_) => 0.2,
        };
        let retries: i64 = match std::env::var("PAPERFORGE_TRANS_OUTPUT_RETRIES") {
            Ok(value) => value
                .parse::<i64>()
                .map_err(|err| format!("invalid translation generation setting: {err}"))?
                .clamp(0, 5),
            Err(_) => 2,
        };
        let is_title = unit.kind == "title" || unit.role == "paper_title";
        let mut system_prompt = if is_title {
            "You are a professional academic translator. Output ONLY the translation.".to_string()
        } else {
            SYSTEM_PROMPT_TEMPLATE
                .replace("{source}", &src_name)
                .replace("{target}", &dst_name)
        };
        let math_tokens: HashSet<String> = MATH_TOKEN_RE
            .find_iter(&unit.text)
            .map(|found| found.as_str().to_string())
            .collect();
        let corrective = format!(
            "Translate fully into {dst_name}; do not copy the source. Preserve every ⟦MATHn⟧ token exactly."
        );
        let mut max_tokens_value = max_tokens;
        let mut length_retried = false;
        let mut user_content = content.clone();
        let mut leaked = false;
        let mut last_reasons: Vec<&str> = Vec::new();
        let mut last_text = String::new();
        for attempt in 0..=retries {
            let temperature_value = if is_title { 0.0 } else { temperature };
            let messages = json!([
                {"role": "system", "content": system_prompt},
                {"role": "user", "content": user_content},
            ]);
            let (finish_reason, response_content) = if self.is_ollama {
                let ollama_payload = json!({
                    "model": self.model,
                    "stream": false,
                    "think": false,
                    "options": {
                        "temperature": temperature_value,
                        "num_predict": max_tokens_value,
                    },
                    "messages": messages,
                });
                let native_url = ollama_native_chat_url(&self.base_url);
                match self.request_json_url(&native_url, &ollama_payload) {
                    Ok(data) => {
                        let content_value = data
                            .get("message")
                            .and_then(|message| message.get("content"))
                            .cloned();
                        let done_reason = data
                            .get("done_reason")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        match content_value {
                            Some(content_value) => (done_reason, content_value),
                            None => {
                                return Err(format!(
                                    "unexpected provider response: {}",
                                    trunc_chars(&data.to_string(), 300)
                                ))
                            }
                        }
                    }
                    Err(err) if err.contains("HTTP 404") || err.contains("HTTP 405") => {
                        // Fallback for OpenAI-only proxies/mocks listening on an Ollama port.
                        let mut fallback_payload = json!({
                            "model": self.model,
                            "temperature": temperature_value,
                            "max_tokens": max_tokens_value,
                            "think": false,
                            "reasoning_effort": "none",
                            "messages": messages,
                        });
                        if !is_reasoning_model(&self.model) {
                            if let Some(obj) = fallback_payload.as_object_mut() {
                                obj.remove("reasoning_effort");
                            }
                        }
                        let data = self.request_json(&fallback_payload)?;
                        extract_openai_choice(&data)?
                    }
                    Err(err) => return Err(err),
                }
            } else {
                let payload = json!({
                    "model": self.model,
                    "temperature": temperature_value,
                    "max_tokens": max_tokens_value,
                    "messages": messages,
                });
                let data = self.request_json(&payload)?;
                extract_openai_choice(&data)?
            };
            if finish_reason == "length" {
                if length_retried {
                    return Err("provider truncated the translation (finish_reason=length); increase PAPERFORGE_TRANS_MAX_TOKENS".to_string());
                }
                max_tokens_value = max_tokens_value.max(1).saturating_mul(2).min(16384);
                length_retried = true;
                user_content = format!("{content}\n\n{corrective}");
                continue;
            }
            let raw_text = match &response_content {
                Value::String(text) => text.clone(),
                Value::Array(parts) => parts
                    .iter()
                    .filter_map(|part| {
                        part.get("text")
                            .and_then(|text| text.as_str())
                            .map(str::to_string)
                    })
                    .collect(),
                _ => String::new(),
            };
            let mut text = strip_think_artifacts(&raw_text);
            let mut reasons: Vec<&str> = Vec::new();
            if text.is_empty() {
                reasons.push("empty");
            }
            if is_zh_target(target_lang) && has_en_zh_duplication(&unit.text, &text) {
                let stripped = strip_verbatim_en_prefix(&unit.text, &text);
                if attempt == retries
                    && !stripped.is_empty()
                    && !has_en_zh_duplication(&unit.text, &stripped)
                {
                    text = stripped;
                } else {
                    reasons.push("source+target duplication");
                }
            }
            if is_hallucinated_length(unit, &text, target_lang) {
                reasons.push("hallucinated length overflow");
            }
            if is_zh_target(target_lang)
                && unit
                    .text
                    .chars()
                    .filter(|ch| ch.is_ascii_alphabetic())
                    .count()
                    >= 8
                && !text.chars().any(is_cjk_char)
            {
                reasons.push("no target-language text");
            }
            if unit.text.chars().count() >= 20
                && target_lang.to_lowercase() != source_lang.to_lowercase()
                && text.trim() == unit.text.trim()
            {
                reasons.push("source echo");
            }
            if math_tokens
                .iter()
                .any(|token| !text.contains(token.as_str()))
            {
                reasons.push("missing math tokens");
            }
            leaked = looks_like_prompt_leak(&text);
            if leaked {
                reasons.push("instruction leak");
            }
            if reasons.is_empty() {
                return Ok(if is_zh_target(target_lang) {
                    to_simplified_chinese(&text)
                } else {
                    text
                });
            }
            last_reasons = reasons;
            last_text = text;
            if attempt < retries {
                if leaked {
                    system_prompt = format!(
                        "You are a professional translator. Output ONLY the translation from {src_name} to {dst_name}."
                    );
                    user_content = format!("{}\n\n{corrective}", unit.text);
                } else if last_reasons.contains(&"hallucinated length overflow") {
                    user_content = format!(
                        "{content}\n\nTranslate ONLY the given short label/heading concisely into {dst_name}. Do NOT add explanations, commentary, or extra sentences."
                    );
                } else if last_reasons.contains(&"source+target duplication") {
                    user_content = format!(
                        "{content}\n\nOutput ONLY the {dst_name} translation. Do NOT repeat the English source text."
                    );
                } else {
                    user_content = format!("{content}\n\n{corrective}");
                }
            }
        }
        if leaked {
            let stripped = strip_prompt_leak(&last_text);
            if !stripped.is_empty() && !looks_like_prompt_leak(&stripped) {
                return Ok(if is_zh_target(target_lang) {
                    to_simplified_chinese(&stripped)
                } else {
                    stripped
                });
            }
            return Err(format!(
                "provider echoed translation instructions after output retries (unit {})",
                unit.unit_id
            ));
        }
        Err(format!(
            "provider returned invalid translation after output retries ({}; unit {})",
            last_reasons.join(", "),
            unit.unit_id
        ))
    }

    fn request_json(&self, payload: &Value) -> Result<Value, String> {
        let url = format!("{}/chat/completions", self.base_url);
        self.request_json_url(&url, payload)
    }

    fn request_json_url(&self, url: &str, payload: &Value) -> Result<Value, String> {
        let retries = env_i64("PAPERFORGE_TRANS_MAX_RETRIES", 4).clamp(0, 20) as u64;
        let raw_backoff = env_f64("PAPERFORGE_TRANS_RETRY_BACKOFF", 1.0);
        let backoff = if raw_backoff.is_finite() && raw_backoff >= 0.0 {
            raw_backoff
        } else {
            1.0
        };
        let fallback_client;
        let client = match &self.client {
            Some(client) => client,
            None => {
                fallback_client = build_http_client(&self.base_url, self.timeout)
                    .map_err(|err| format!("provider request failed: {err}"))?;
                &fallback_client
            }
        };
        let mut attempt: u64 = 0;
        loop {
            if self.cancelled() {
                return Err(CANCELLED_MARKER.to_string());
            }
            let mut request = client.post(url).json(payload);
            if !self.api_key.is_empty() {
                request = request.bearer_auth(&self.api_key);
            }
            match request.send() {
                Ok(response) => {
                    let status = response.status().as_u16();
                    let retryable = matches!(status, 408 | 409 | 425 | 429 | 500 | 502 | 503 | 504);
                    if retryable && attempt < retries {
                        let retry_after = response
                            .headers()
                            .get("retry-after")
                            .and_then(|value| value.to_str().ok())
                            .and_then(retry_after_seconds);
                        let wait = retry_after.unwrap_or_else(|| {
                            let exp = backoff * 2f64.powi(attempt.min(16) as i32);
                            safe_duration_secs(exp + jitter(backoff), 1.0, 300.0)
                        });
                        if self.sleep_or_cancel(wait) {
                            return Err(CANCELLED_MARKER.to_string());
                        }
                        attempt += 1;
                        continue;
                    }
                    if !(200..300).contains(&status) {
                        let body = response.text().unwrap_or_default();
                        let truncated = trunc_chars(&body, 500);
                        return Err(format_http_error(status, &truncated));
                    }
                    let body = response
                        .text()
                        .map_err(|err| format!("unexpected provider response: {err}"))?;
                    let parsed: Value = serde_json::from_str(&body)
                        .map_err(|err| format!("unexpected provider response: {err}"))?;
                    if !parsed.is_object() {
                        return Err(format!(
                            "unexpected provider response: {}",
                            trunc_chars(&parsed.to_string(), 300)
                        ));
                    }
                    return Ok(parsed);
                }
                Err(err) => {
                    if attempt >= retries {
                        return Err(format_reqwest_error(&err));
                    }
                    let exp = backoff * 2f64.powi(attempt.min(16) as i32);
                    let wait = safe_duration_secs(exp + jitter(backoff), 1.0, 300.0);
                    if self.sleep_or_cancel(wait) {
                        return Err(CANCELLED_MARKER.to_string());
                    }
                    attempt += 1;
                }
            }
        }
    }

    /// Sleeps, returning true when cancellation interrupted the wait.
    fn sleep_or_cancel(&self, wait: Duration) -> bool {
        let deadline = Instant::now() + wait;
        loop {
            if self.cancelled() {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return self.cancelled();
            }
            std::thread::sleep((deadline - now).min(Duration::from_millis(10)));
        }
    }
}

impl TranslationProvider for OpenAICompatProvider {
    fn name(&self) -> String {
        format!("openai:{}", self.model)
    }

    fn translate(
        &self,
        units: &[TranslationUnit],
        source_lang: &str,
        target_lang: &str,
        glossary: &BTreeMap<String, String>,
    ) -> Result<Vec<String>, String> {
        units
            .iter()
            .map(|unit| self.translate_one(unit, source_lang, target_lang, glossary))
            .collect()
    }
}

/// Compatibility name for Ollama's OpenAI-compatible /v1 endpoint.
#[derive(Clone, Debug)]
pub struct OllamaProvider(pub OpenAICompatProvider);

fn extract_openai_choice(data: &Value) -> Result<(String, Value), String> {
    let choice = data
        .get("choices")
        .and_then(|choices| choices.as_array())
        .and_then(|choices| choices.first());
    match choice {
        Some(choice) => {
            let content_value = choice
                .get("message")
                .and_then(|message| message.get("content"))
                .cloned();
            match content_value {
                Some(content_value) => Ok((
                    choice
                        .get("finish_reason")
                        .and_then(|reason| reason.as_str())
                        .unwrap_or("")
                        .to_string(),
                    content_value,
                )),
                None => Err(format!(
                    "unexpected provider response: {}",
                    trunc_chars(&data.to_string(), 300)
                )),
            }
        }
        None => Err(format!(
            "unexpected provider response: {}",
            trunc_chars(&data.to_string(), 300)
        )),
    }
}

impl OllamaProvider {
    pub fn new(
        api_key: impl Into<String>,
        base_url: impl Into<String>,
        model: impl Into<String>,
        timeout: Option<Duration>,
    ) -> Self {
        let mut base_url = base_url.into().trim_end_matches('/').to_string();
        if !base_url.ends_with("/v1") && !base_url.ends_with("/chat/completions") {
            base_url.push_str("/v1");
        }
        let mut inner = OpenAICompatProvider::new(api_key, base_url, model, timeout);
        inner.is_ollama = true;
        Self(inner)
    }

    pub fn from_env() -> Self {
        Self::new(
            std::env::var("PAPERFORGE_TRANS_API_KEY")
                .ok()
                .filter(|value| !value.is_empty())
                .or_else(|| std::env::var("OPENAI_API_KEY").ok())
                .unwrap_or_default(),
            std::env::var("PAPERFORGE_TRANS_BASE_URL")
                .ok()
                .filter(|value| !value.is_empty())
                .or_else(|| std::env::var("PAPERFORGE_TRANS_OLLAMA_URL").ok())
                .unwrap_or_else(|| "http://127.0.0.1:11434/v1".to_string()),
            std::env::var("PAPERFORGE_TRANS_MODEL")
                .ok()
                .filter(|value| !value.is_empty())
                .or_else(|| std::env::var("PAPERFORGE_TRANS_OLLAMA_MODEL").ok())
                .unwrap_or_else(|| "hy-mt2-translate:latest".to_string()),
            None,
        )
    }
}

impl TranslationProvider for OllamaProvider {
    fn name(&self) -> String {
        self.0.name()
    }

    fn translate(
        &self,
        units: &[TranslationUnit],
        source_lang: &str,
        target_lang: &str,
        glossary: &BTreeMap<String, String>,
    ) -> Result<Vec<String>, String> {
        self.0.translate(units, source_lang, target_lang, glossary)
    }
}

thread_local! {
    static RNG_STATE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn format_http_error(status: u16, body: &str) -> String {
    match status {
        429 => format!("rate limited: HTTP {status}: {body}"),
        401 | 403 => format!("auth error: HTTP {status}: {body}"),
        408 | 504 => format!("timeout: HTTP {status}: {body}"),
        500..=599 => format!("network error: HTTP {status}: {body}"),
        _ => format!("provider HTTP {status}: {body}"),
    }
}

fn format_reqwest_error(err: &reqwest::Error) -> String {
    if err.is_timeout() {
        format!("timeout: provider request failed: {err}")
    } else {
        format!("network error: provider request failed: {err}")
    }
}

/// `random.uniform(0, backoff)` without a rand dependency (xorshift64 star).
fn jitter(backoff: f64) -> f64 {
    if !backoff.is_finite() || backoff <= 0.0 {
        return 0.0;
    }
    RNG_STATE.with(|cell| {
        let mut state = cell.get();
        if state == 0 {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos() as u64)
                .unwrap_or(0x9e37_79b9_7f4a_7c15);
            state = nanos ^ 0xa076_1d64_78bd_642f;
            if state == 0 {
                state = 0x9e37_79b9_7f4a_7c15;
            }
        }
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        cell.set(state);
        let value = state.wrapping_mul(0x2545_f491_4f6c_dd1d);
        (value % 1_000_000) as f64 / 1_000_000.0 * backoff
    })
}

fn retry_after_seconds(value: &str) -> Option<Duration> {
    if let Ok(seconds) = value.trim().parse::<f64>() {
        if !seconds.is_finite() {
            return None;
        }
        return Some(safe_duration_secs(seconds, 0.0, 300.0));
    }
    parse_http_date(value).map(|epoch| {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs() as i64)
            .unwrap_or(0);
        safe_duration_secs((epoch - now).max(0) as f64, 0.0, 300.0)
    })
}

fn month_number(name: &str) -> Option<i64> {
    Some(match name {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    })
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Parse IMF-fixdate (`Sun, 06 Nov 1994 08:49:37 GMT`) and RFC 850 dates.
fn parse_http_date(value: &str) -> Option<i64> {
    let (_, rest) = value.split_once(',')?;
    let rest = rest.trim();
    // IMF-fixdate: 06 Nov 1994 08:49:37 GMT
    // RFC 850:     06-Nov-94 08:49:37 GMT
    let (date_part, time_part) = rest.split_once(' ')?;
    let (day, month_name, year) = if let Some((day, rest)) = date_part.split_once('-') {
        let (month_name, year) = rest.split_once('-')?;
        let mut year: i64 = year.parse().ok()?;
        if year < 70 {
            year += 2000;
        } else if year < 100 {
            year += 1900;
        }
        (day, month_name, year)
    } else {
        let mut fields = date_part.split_whitespace();
        let day = fields.next()?;
        let month_name = fields.next()?;
        let year: i64 = fields.next()?.parse().ok()?;
        (day, month_name, year)
    };
    let day: i64 = day.parse().ok()?;
    let month = month_number(month_name)?;
    let mut time_fields = time_part.split(':');
    let hour: i64 = time_fields.next()?.parse().ok()?;
    let minute: i64 = time_fields.next()?.parse().ok()?;
    let second: i64 = time_fields.next()?.parse().ok()?;
    Some(days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second)
}

const CACHE_FLUSH_INTERVAL: usize = 16;
pub const CACHE_SCHEMA_VERSION: u32 = 1;

fn deserialize_u64_flexible<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    match value {
        Value::Number(num) => num
            .as_u64()
            .ok_or_else(|| serde::de::Error::custom("expected unsigned integer")),
        Value::String(text) => text.trim().parse::<u64>().map_err(serde::de::Error::custom),
        Value::Null => Ok(0),
        _ => Err(serde::de::Error::custom("expected unix seconds")),
    }
}

/// Self-describing compact translation cache artifact (`trans-cache.<lang>.json`).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CanonicalTranslationCache {
    pub schema_version: u32,
    #[serde(default)]
    pub source_lang: String,
    #[serde(default)]
    pub target_lang: String,
    #[serde(default)]
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider: String,
    #[serde(default)]
    pub source_pdf_sha256: String,
    #[serde(default, deserialize_with = "deserialize_u64_flexible")]
    pub updated_at: u64,
    #[serde(default)]
    pub entries: BTreeMap<String, String>,
}

/// Metadata stamped onto a canonical translation cache written by `--cache-out`.
#[derive(Clone, Debug, Default)]
pub struct CacheEnvelopeMeta {
    pub source_lang: String,
    pub target_lang: String,
    pub model: String,
    pub provider: String,
    pub source_pdf_sha256: String,
}

#[derive(Clone, Debug, Default)]
pub struct CacheApplyStats {
    pub tasks: usize,
    pub cache_hits: usize,
    pub cache_misses: usize,
    pub missing_units: usize,
}

fn unix_secs_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// Load either a canonical `trans-cache.<lang>.json` envelope or a legacy flat
/// `.translation_cache.json` map (`{ "<cache_key>": "<translated_text>" }`).
pub fn load_cache_file(path: &Path) -> Result<CanonicalTranslationCache, String> {
    let raw = std::fs::read_to_string(path).map_err(|error| {
        format!(
            "failed to read translation cache {}: {error}",
            path.display()
        )
    })?;
    let trimmed = raw.trim_start_matches('\u{feff}');
    let value: Value = serde_json::from_str(trimmed)
        .map_err(|error| format!("invalid translation cache JSON {}: {error}", path.display()))?;
    let Value::Object(object) = value else {
        return Err(format!(
            "translation cache {} must be a JSON object",
            path.display()
        ));
    };
    if object.contains_key("schema_version") && object.get("entries").is_some_and(Value::is_object)
    {
        return serde_json::from_value(Value::Object(object)).map_err(|error| {
            format!(
                "invalid canonical translation cache {}: {error}",
                path.display()
            )
        });
    }
    let mut entries = BTreeMap::new();
    for (key, val) in object {
        entries.insert(key, python_str(&val));
    }
    Ok(CanonicalTranslationCache {
        schema_version: 0,
        entries,
        ..Default::default()
    })
}

/// Build deduplicated candidate provider names for offline cache lookups.
pub fn candidate_provider_names(
    explicit_provider: Option<&str>,
    explicit_model: Option<&str>,
    cache: &CanonicalTranslationCache,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push_unique = |name: String| {
        let trimmed = name.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
            out.push(trimmed.to_string());
        }
    };
    let push_model = |model: &str, push: &mut dyn FnMut(String)| {
        let trimmed = model.trim();
        if trimmed.is_empty() {
            return;
        }
        if trimmed.eq_ignore_ascii_case("mock") {
            push("mock".to_string());
            return;
        }
        if trimmed.contains(':') {
            // Could be a full provider name (`openai:model`) or an Ollama tag (`model:latest`).
            push(format!("openai:{trimmed}"));
            push(format!("ollama:{trimmed}"));
            push(trimmed.to_string());
        } else {
            push(format!("openai:{trimmed}"));
            push(format!("ollama:{trimmed}"));
            push(trimmed.to_string());
        }
    };

    if let Some(p) = explicit_provider {
        push_unique(p.to_string());
    }
    if let Some(m) = explicit_model {
        push_model(m, &mut push_unique);
    }
    if !cache.provider.is_empty() {
        push_unique(cache.provider.clone());
    }
    if !cache.model.is_empty() {
        push_model(&cache.model, &mut push_unique);
    }
    push_unique("mock".to_string());
    for env_key in [
        "PAPERFORGE_TRANS_MODEL",
        "OPENAI_MODEL",
        "PAPERFORGE_TRANS_OLLAMA_MODEL",
    ] {
        if let Ok(model) = std::env::var(env_key) {
            push_model(&model, &mut push_unique);
        }
    }
    out
}

/// Populate `units[i].target_text` strictly from a loaded translation cache.
/// Makes zero network or LLM calls. Falls back to source text on misses.
pub fn populate_units_from_cache(
    units: &mut [TranslationUnit],
    cache: &CanonicalTranslationCache,
    source_lang: &str,
    target_lang: &str,
    glossary: &BTreeMap<String, String>,
    provider_candidates: &[String],
) -> CacheApplyStats {
    let original_count = units.len();
    let mut work_units: Vec<TranslationUnit> = Vec::with_capacity(original_count);
    let mut tokens_by_index: Vec<Vec<String>> = Vec::with_capacity(original_count);
    for unit in units.iter() {
        let (protected, tokens) = protect_math(&unit.text);
        tokens_by_index.push(tokens);
        let mut work = unit.clone();
        work.text = protected;
        work.target_text = String::new();
        work_units.push(work);
    }

    let tasks = plan_tasks(&mut work_units);
    let mut stats = CacheApplyStats {
        tasks: tasks.len(),
        ..Default::default()
    };

    let lookup = |unit: &TranslationUnit| -> Option<&str> {
        for provider_name in provider_candidates {
            let key = cache_key(provider_name, source_lang, target_lang, glossary, unit);
            if let Some(value) = cache.entries.get(&key) {
                if !looks_like_prompt_leak(value) {
                    return Some(value.as_str());
                }
            }
        }
        None
    };

    for task in &tasks {
        let mut matched = false;
        if task.batch {
            if let Some(cached) = lookup(&task.probe) {
                if let Some(parts) = parse_batch(cached, task.indices.len()) {
                    if !parts.iter().any(|part| looks_like_prompt_leak(part)) {
                        for (&idx, part) in task.indices.iter().zip(parts.iter()) {
                            let source = work_units[idx].text.clone();
                            work_units[idx].target_text = clean_unit_output(part, &source);
                        }
                        matched = true;
                        stats.cache_hits += 1;
                    }
                }
            }
            if !matched {
                let mut per_unit_hits = 0usize;
                for &idx in &task.indices {
                    let probe = work_units[idx].clone();
                    if let Some(cached) = lookup(&probe) {
                        work_units[idx].target_text = clean_unit_output(cached, &probe.text);
                        per_unit_hits += 1;
                    } else {
                        work_units[idx].target_text = probe.text;
                        stats.missing_units += 1;
                    }
                }
                if per_unit_hits == task.indices.len() {
                    stats.cache_hits += 1;
                } else {
                    stats.cache_misses += 1;
                }
            }
        } else {
            let idx = task.indices[0];
            if let Some(cached) = lookup(&task.probe) {
                work_units[idx].target_text = clean_unit_output(cached, &task.probe.text);
                stats.cache_hits += 1;
            } else {
                work_units[idx].target_text = work_units[idx].text.clone();
                stats.cache_misses += 1;
                stats.missing_units += 1;
            }
        }
    }

    for (idx, original) in units.iter_mut().enumerate() {
        let tokens = &tokens_by_index[idx];
        let (restored, _) = restore_math_with_count(&work_units[idx].target_text, tokens);
        let normalized = normalize_inline_latex(&restored);
        original.target_text = if is_zh_target(target_lang) {
            to_simplified_chinese(&normalized)
        } else {
            normalized
        };
    }

    stats
}

/// Content-addressed translation cache (supports both canonical envelope and legacy flat map).
struct TranslationCache {
    path: Option<PathBuf>,
    meta: Option<CacheEnvelopeMeta>,
    data: BTreeMap<String, String>,
    dirty_since_save: usize,
}

impl TranslationCache {
    fn load_from_sources(
        read_paths: &[&Path],
        write_path: Option<&Path>,
        meta: Option<CacheEnvelopeMeta>,
    ) -> Self {
        let mut data = BTreeMap::new();
        for path in read_paths {
            if !path.is_file() {
                continue;
            }
            if let Ok(loaded) = load_cache_file(path) {
                for (key, value) in loaded.entries {
                    data.insert(key, value);
                }
            }
        }
        Self {
            path: write_path.map(Path::to_path_buf),
            meta,
            data,
            dirty_since_save: 0,
        }
    }

    fn get(&self, key: &str) -> Option<&str> {
        self.data.get(key).map(|value| value.as_str())
    }

    fn put(&mut self, key: String, value: String) {
        self.data.insert(key, value);
        self.dirty_since_save += 1;
    }

    fn save_if_due(&mut self) {
        if self.dirty_since_save >= CACHE_FLUSH_INTERVAL {
            self.save();
        }
    }

    fn save_final(&mut self) {
        if self.meta.is_some() {
            let needs_create = self
                .path
                .as_ref()
                .map(|path| !path.is_file())
                .unwrap_or(false);
            if needs_create {
                self.save_force();
                return;
            }
        }
        self.save();
    }

    fn save(&mut self) {
        if self.dirty_since_save == 0 {
            return;
        }
        self.save_force();
    }

    fn save_force(&mut self) {
        let Some(path) = &self.path else {
            self.dirty_since_save = 0;
            return;
        };
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                if let Err(error) = std::fs::create_dir_all(parent) {
                    eprintln!(
                        "warning: failed to create translation cache dir {}: {error}",
                        parent.display()
                    );
                    return;
                }
            }
        }
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let base_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(".translation_cache.json");
        let tmp = path.with_file_name(format!("{base_name}.{}.{nanos}.tmp", std::process::id()));
        let body_result = if let Some(ref meta) = self.meta {
            let envelope = CanonicalTranslationCache {
                schema_version: CACHE_SCHEMA_VERSION,
                source_lang: meta.source_lang.clone(),
                target_lang: meta.target_lang.clone(),
                model: meta.model.clone(),
                provider: meta.provider.clone(),
                source_pdf_sha256: meta.source_pdf_sha256.clone(),
                updated_at: unix_secs_now(),
                entries: self.data.clone(),
            };
            serde_json::to_string(&envelope)
        } else {
            serde_json::to_string_pretty(&self.data).map(|s| format!("{s}\n"))
        };
        let body = match body_result {
            Ok(body) => body,
            Err(error) => {
                eprintln!("warning: failed to serialize translation cache: {error}");
                return;
            }
        };
        if let Err(error) = std::fs::write(&tmp, body) {
            eprintln!(
                "warning: failed to write translation cache {}: {error}",
                tmp.display()
            );
            return;
        }
        if let Err(error) = std::fs::rename(&tmp, path) {
            let _ = std::fs::remove_file(&tmp);
            eprintln!(
                "warning: failed to replace translation cache {}: {error}",
                path.display()
            );
            return;
        }
        self.dirty_since_save = 0;
    }
}

fn python_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::Null => "None".to_string(),
        other => other.to_string(),
    }
}

fn json_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string())
}

/// Reproduces Python `json.dumps(payload, ensure_ascii=False, sort_keys=True)`
/// (default separators) so existing `.translation_cache.json` keys still hit.
fn cache_key(
    provider_name: &str,
    source_lang: &str,
    target_lang: &str,
    glossary: &BTreeMap<String, String>,
    unit: &TranslationUnit,
) -> String {
    let glossary_json = format!(
        "[{}]",
        glossary
            .iter()
            .map(|(key, value)| format!("[{}, {}]", json_string(key), json_string(value)))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let payload = format!(
        "{{\"cache_version\": 5, \"caption_label\": {}, \"context\": {}, \"glossary\": {}, \"kind\": {}, \"provider\": {}, \"source_lang\": {}, \"target_lang\": {}, \"text\": {}}}",
        json_string(&unit.caption_label),
        json_string(&unit.context),
        glossary_json,
        json_string(&unit.kind),
        json_string(provider_name),
        json_string(source_lang),
        json_string(target_lang),
        json_string(&unit.text),
    );
    hex::encode(Sha256::digest(payload.as_bytes()))
}

const MAX_BATCH_CHARS: usize = 4200;
const MAX_BATCH_PARAGRAPHS: usize = 10;

#[derive(Clone, Debug, Default)]
pub struct TranslateStats {
    pub provider: String,
    pub tasks: usize,
    pub cache_hits: usize,
    pub provider_calls: usize,
    pub batch_fallbacks: usize,
    pub output_fallbacks: usize,
    pub retranslated: usize,
    pub source_chars: usize,
    pub target_chars: usize,
    pub math_tokens: usize,
    pub missing_math: usize,
}

impl TranslateStats {
    pub fn effect_json(&self) -> Map<String, Value> {
        let ratio = if self.source_chars == 0 {
            0.0
        } else {
            ((self.target_chars as f64 / self.source_chars as f64) * 1000.0).round() / 1000.0
        };
        let mut object = Map::new();
        object.insert("provider".to_string(), json!(self.provider));
        object.insert("tasks".to_string(), json!(self.tasks));
        object.insert("cache_hits".to_string(), json!(self.cache_hits));
        object.insert("provider_calls".to_string(), json!(self.provider_calls));
        object.insert("batch_fallbacks".to_string(), json!(self.batch_fallbacks));
        object.insert("output_fallbacks".to_string(), json!(self.output_fallbacks));
        object.insert("retranslated".to_string(), json!(self.retranslated));
        object.insert("source_chars".to_string(), json!(self.source_chars));
        object.insert("target_chars".to_string(), json!(self.target_chars));
        object.insert("target_source_ratio".to_string(), json!(ratio));
        object.insert("math_tokens".to_string(), json!(self.math_tokens));
        object.insert("missing_math".to_string(), json!(self.missing_math));
        object
    }
}

struct Task {
    indices: Vec<usize>,
    probe: TranslationUnit,
    batch: bool,
    cache_key: String,
}

fn plain_tags(text: &str) -> String {
    static PLAIN_TAGS_RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)</?(?:p|sup|sub)>").unwrap());
    PLAIN_TAGS_RE.replace_all(text, "").trim().to_string()
}

/// Group units by role: coherent body chunks, isolated captions/headings.
fn plan_tasks(work: &mut [TranslationUnit]) -> Vec<Task> {
    fn section_context(path: &[(i64, String)]) -> String {
        path.iter()
            .filter(|(_, label)| !label.is_empty())
            .map(|(_, label)| label.as_str())
            .collect::<Vec<_>>()
            .join(" > ")
    }
    let mut tasks: Vec<Task> = Vec::new();
    let mut section_path: Vec<(i64, String)> = Vec::new();
    let mut i = 0;
    while i < work.len() {
        let kind = work[i].kind.clone();
        let role = work[i].role.clone();
        if kind == "title" || role == "paper_title" {
            work[i].context.clear();
            tasks.push(Task {
                indices: vec![i],
                probe: work[i].clone(),
                batch: false,
                cache_key: String::new(),
            });
            i += 1;
            continue;
        }
        if kind == "heading" || role_in(&role, HEADING_ROLES) {
            let parent_context = if work[i].context.is_empty() {
                section_context(&section_path)
            } else {
                work[i].context.clone()
            };
            let level = work[i]
                .heading_level
                .filter(|level| *level > 0)
                .map(|level| level as i64)
                .unwrap_or(1);
            while section_path
                .last()
                .map(|(lvl, _)| *lvl >= level)
                .unwrap_or(false)
            {
                section_path.pop();
            }
            let label: String = plain_tags(&work[i].text).chars().take(80).collect();
            section_path.push((level, label));
            work[i].context = parent_context;
            tasks.push(Task {
                indices: vec![i],
                probe: work[i].clone(),
                batch: false,
                cache_key: String::new(),
            });
            i += 1;
            continue;
        }
        if kind == "caption" || matches!(role.as_str(), "figure_caption" | "table_caption") {
            work[i].context.clear();
            tasks.push(Task {
                indices: vec![i],
                probe: work[i].clone(),
                batch: false,
                cache_key: String::new(),
            });
            i += 1;
            continue;
        }
        if kind == "paragraph" && role == "body_paragraph" {
            let mut group = vec![i];
            let mut total = char_count(&work[i].text);
            let mut j = i + 1;
            while j < work.len() && group.len() < MAX_BATCH_PARAGRAPHS && total < MAX_BATCH_CHARS {
                let next = &work[j];
                if !(next.kind == "paragraph" && next.role == "body_paragraph") {
                    break;
                }
                if !next.context.is_empty()
                    && !work[i].context.is_empty()
                    && next.context != work[i].context
                {
                    break;
                }
                let next_len = char_count(&next.text);
                if total + next_len > MAX_BATCH_CHARS {
                    break;
                }
                group.push(j);
                total += next_len;
                j += 1;
            }
            let ctx = if work[i].context.is_empty() {
                section_context(&section_path)
            } else {
                work[i].context.clone()
            };
            for &idx in &group {
                work[idx].context = ctx.clone();
            }
            if group.len() == 1 {
                tasks.push(Task {
                    indices: group.clone(),
                    probe: work[group[0]].clone(),
                    batch: false,
                    cache_key: String::new(),
                });
            } else {
                let chunk = group
                    .iter()
                    .map(|&idx| format!("<p>{}</p>", work[idx].text.trim()))
                    .collect::<Vec<_>>()
                    .join("\n");
                tasks.push(Task {
                    indices: group.clone(),
                    probe: TranslationUnit {
                        unit_id: format!("batch_{:04}", tasks.len() + 1),
                        kind: "paragraph".to_string(),
                        role: "body_paragraph".to_string(),
                        text: chunk,
                        block_ids: group
                            .iter()
                            .flat_map(|&idx| work[idx].block_ids.iter().cloned())
                            .collect(),
                        font_size: work[group[0]].font_size,
                        heading_level: None,
                        target_text: String::new(),
                        context: ctx.clone(),
                        owner_id: String::new(),
                        caption_label: String::new(),
                    },
                    batch: true,
                    cache_key: String::new(),
                });
            }
            i = j;
            continue;
        }
        if work[i].context.is_empty() {
            let ctx = section_context(&section_path);
            work[i].context = ctx;
        }
        tasks.push(Task {
            indices: vec![i],
            probe: work[i].clone(),
            batch: false,
            cache_key: String::new(),
        });
        i += 1;
    }
    tasks
}

fn parse_batch(raw: &str, expected: usize) -> Option<Vec<String>> {
    static P_PARSE_RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?is)<p[^>]*>(.*?)</p>").unwrap());
    static BLANK_LINE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n\s*\n").unwrap());
    let parts: Vec<String> = P_PARSE_RE
        .captures_iter(raw)
        .map(|caps| caps[1].trim().to_string())
        .filter(|part| !part.is_empty())
        .collect();
    if parts.len() == expected {
        return Some(parts);
    }
    if !raw.to_lowercase().contains("<p") && expected > 1 {
        let alt: Vec<String> = BLANK_LINE_RE
            .split(raw)
            .map(|part| part.trim().to_string())
            .filter(|part| !part.is_empty())
            .collect();
        if alt.len() == expected {
            return Some(alt);
        }
    }
    None
}

/// Split at paragraph/sentence boundaries when possible, never inside math tokens.
fn split_long_text(text: &str, limit: usize) -> Vec<String> {
    static MATH_SPAN_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"⟦MATH\d+⟧").unwrap());
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    // byte offset of each char index (+ sentinel) for span conversion
    let mut byte_offsets: Vec<usize> = Vec::with_capacity(n + 1);
    let mut offset = 0;
    for ch in &chars {
        byte_offsets.push(offset);
        offset += ch.len_utf8();
    }
    byte_offsets.push(offset);
    let byte_to_char = |byte: usize| -> usize {
        byte_offsets
            .binary_search(&byte)
            .unwrap_or_else(|idx| idx.saturating_sub(1))
    };
    let spans: Vec<(usize, usize)> = MATH_SPAN_RE
        .find_iter(text)
        .map(|found| (byte_to_char(found.start()), byte_to_char(found.end())))
        .collect();
    let mut chunks: Vec<String> = Vec::new();
    let mut start = 0;
    let mut token_index = 0;
    while start < n {
        while token_index < spans.len() && spans[token_index].1 <= start {
            token_index += 1;
        }
        let mut end = (start + limit).min(n);
        if end == n {
            chunks.push(chars[start..].iter().collect());
            break;
        }
        if token_index < spans.len() {
            let (token_start, token_end) = spans[token_index];
            if token_start < end && end < token_end {
                end = if token_start > start {
                    token_start
                } else {
                    token_end
                };
            }
        }
        let segment = &chars[start..end];
        let boundary = segment
            .iter()
            .rposition(|ch| *ch == '\n' || *ch == '\r')
            .or_else(|| {
                segment
                    .iter()
                    .rposition(|ch| matches!(ch, '.' | '!' | '?' | '。' | '！' | '？' | '；' | ';'))
            })
            .or_else(|| segment.iter().rposition(|ch| *ch == ' ' || *ch == '\t'));
        if let Some(boundary) = boundary {
            end = start + boundary + 1;
        }
        if end <= start {
            end = (start + 1).min(n);
        }
        chunks.push(chars[start..end].iter().collect());
        start = end;
    }
    chunks
}

fn join_translations(parts: &[String], source_chunks: &[String], target_lang: &str) -> String {
    let mut joined = String::new();
    for (index, part) in parts.iter().enumerate() {
        joined.push_str(part);
        if index + 1 < parts.len() {
            if source_chunks[index].ends_with('\n') || source_chunks[index].ends_with('\r') {
                joined.push('\n');
            } else if !is_zh_target(target_lang) {
                joined.push(' ');
            }
        }
    }
    joined
}

/// Detect outputs the model left in English when the target is Chinese.
fn needs_retranslate(source: &str, target: &str, target_lang: &str) -> bool {
    if !is_zh_target(target_lang) {
        return false;
    }
    let src_plain = plain_tags(source);
    let tgt_plain = plain_tags(target);
    if tgt_plain
        .chars()
        .any(|ch| ('\u{4e00}'..='\u{9fff}').contains(&ch))
    {
        return false;
    }
    if src_plain
        .chars()
        .filter(|ch| ch.is_ascii_alphabetic())
        .count()
        < 8
    {
        return false;
    }
    let mut run = 0usize;
    for ch in tgt_plain.chars() {
        if ch.is_ascii_alphabetic() {
            run += 1;
            if run >= 3 {
                return true;
            }
        } else {
            run = 0;
        }
    }
    false
}

enum TaskError {
    /// Provider returned unusable output; Python falls back to source text.
    Output(String),
    Fatal(String),
    Cancelled,
}

fn is_output_error(message: &str) -> bool {
    message.contains("provider returned invalid translation after output retries")
        || message.contains("provider echoed translation instructions after output retries")
}

fn classify_error(message: String) -> TaskError {
    if message == CANCELLED_MARKER {
        TaskError::Cancelled
    } else if is_output_error(&message) {
        TaskError::Output(message)
    } else {
        TaskError::Fatal(message)
    }
}

struct TaskResult {
    parts: Vec<String>,
    cache_value: Option<String>,
    batch_fallback: bool,
    failed_members: Vec<usize>,
}

fn call_provider(
    provider: &dyn TranslationProvider,
    units: &[TranslationUnit],
    source_lang: &str,
    target_lang: &str,
    glossary: &BTreeMap<String, String>,
) -> Result<Vec<String>, TaskError> {
    provider
        .translate(units, source_lang, target_lang, glossary)
        .map_err(classify_error)
}

fn first_translation(translations: Vec<String>, unit_count: usize) -> Result<String, TaskError> {
    translations.into_iter().next().ok_or_else(|| {
        TaskError::Fatal(format!(
            "provider returned 0 translations for {unit_count} units"
        ))
    })
}

fn run_task(
    task: &Task,
    work: &[TranslationUnit],
    provider: &dyn TranslationProvider,
    source_lang: &str,
    target_lang: &str,
    glossary: &BTreeMap<String, String>,
    cancel: Option<&AtomicBool>,
) -> Result<TaskResult, TaskError> {
    let check = |cancel: Option<&AtomicBool>| -> Result<(), TaskError> {
        check_cancel(cancel).map_err(|_| TaskError::Cancelled)
    };
    check(cancel)?;
    if task.batch {
        let probe_units = vec![task.probe.clone()];
        match call_provider(provider, &probe_units, source_lang, target_lang, glossary) {
            Ok(translations) => {
                let raw = first_translation(translations, 1)?;
                check(cancel)?;
                if let Some(parts) = parse_batch(&raw, task.indices.len()) {
                    let cleaned = parts
                        .iter()
                        .zip(task.indices.iter())
                        .map(|(part, &idx)| clean_unit_output(part, &work[idx].text))
                        .collect();
                    return Ok(TaskResult {
                        parts: cleaned,
                        cache_value: Some(raw),
                        batch_fallback: false,
                        failed_members: Vec::new(),
                    });
                }
            }
            Err(TaskError::Output(_)) => {
                // Multi-paragraph `<p>` batch failed provider output checks
                // (common on smaller local MT models). Fall back to per-unit
                // translation rather than leaving all units in the batch
                // untranslated.
            }
            Err(other) => return Err(other),
        }
        check(cancel)?;
        let mut cleaned = Vec::with_capacity(task.indices.len());
        let mut failed_members = Vec::new();
        for &idx in &task.indices {
            check(cancel)?;
            let member = &work[idx];
            match call_provider(
                provider,
                std::slice::from_ref(member),
                source_lang,
                target_lang,
                glossary,
            ) {
                Ok(translations) => {
                    let raw = first_translation(translations, 1)?;
                    cleaned.push(clean_unit_output(&raw, &member.text));
                }
                Err(TaskError::Output(_)) => {
                    failed_members.push(idx);
                    cleaned.push(member.text.clone());
                }
                Err(other) => return Err(other),
            }
        }
        if failed_members.len() == task.indices.len() {
            return Err(TaskError::Output(
                "provider returned invalid translation after output retries (batch fallback)"
                    .to_string(),
            ));
        }
        return Ok(TaskResult {
            parts: cleaned,
            cache_value: None,
            batch_fallback: true,
            failed_members,
        });
    }
    let limit = env_i64("PAPERFORGE_TRANS_MAX_UNIT_CHARS", 6000).max(1) as usize;
    if char_count(&task.probe.text) > limit {
        let chunks = split_long_text(&task.probe.text, limit);
        let mut translated: Vec<String> = Vec::with_capacity(chunks.len());
        for chunk in &chunks {
            check(cancel)?;
            let mut chunk_unit = task.probe.clone();
            chunk_unit.text = chunk.clone();
            let result = first_translation(
                call_provider(
                    provider,
                    std::slice::from_ref(&chunk_unit),
                    source_lang,
                    target_lang,
                    glossary,
                )?,
                1,
            )?;
            check(cancel)?;
            translated.push(clean_unit_output(&result, chunk));
        }
        let joined = join_translations(&translated, &chunks, target_lang);
        return Ok(TaskResult {
            parts: vec![joined.clone()],
            cache_value: Some(joined),
            batch_fallback: false,
            failed_members: Vec::new(),
        });
    }
    let raw = first_translation(
        call_provider(
            provider,
            std::slice::from_ref(&task.probe),
            source_lang,
            target_lang,
            glossary,
        )?,
        1,
    )?;
    check(cancel)?;
    let cleaned = clean_unit_output(&raw, &task.probe.text);
    Ok(TaskResult {
        cache_value: Some(cleaned.clone()),
        parts: vec![cleaned],
        batch_fallback: false,
        failed_members: Vec::new(),
    })
}

/// Translate units with role prompts, paragraph chunks, math protection, retries.
#[allow(clippy::too_many_arguments)]
pub fn translate_units(
    units: &mut [TranslationUnit],
    provider: &dyn TranslationProvider,
    source_lang: &str,
    target_lang: &str,
    glossary: &BTreeMap<String, String>,
    cache_path: Option<&Path>,
    progress: &mut dyn FnMut(&str, Map<String, Value>),
    cancel: Option<&AtomicBool>,
) -> Result<TranslateStats, String> {
    let read_paths: Vec<&Path> = cache_path.into_iter().collect();
    translate_units_with_cache(
        units,
        provider,
        source_lang,
        target_lang,
        glossary,
        &read_paths,
        cache_path,
        None,
        progress,
        cancel,
    )
}

/// Translate units with explicit cache read sources and optional canonical envelope output.
#[allow(clippy::too_many_arguments)]
pub fn translate_units_with_cache(
    units: &mut [TranslationUnit],
    provider: &dyn TranslationProvider,
    source_lang: &str,
    target_lang: &str,
    glossary: &BTreeMap<String, String>,
    cache_read_paths: &[&Path],
    cache_write_path: Option<&Path>,
    cache_meta: Option<CacheEnvelopeMeta>,
    progress: &mut dyn FnMut(&str, Map<String, Value>),
    cancel: Option<&AtomicBool>,
) -> Result<TranslateStats, String> {
    check_cancel(cancel)?;
    // Mirror the caller's flag into an Arc the provider can consult during
    // HTTP retry sleeps; a scoped watcher thread keeps the mirror fresh.
    if let Some(flag) = cancel {
        let mirror = Arc::new(AtomicBool::new(flag.load(Ordering::Relaxed)));
        let done = Arc::new(AtomicBool::new(false));
        std::thread::scope(|scope| {
            let mirror_watch = mirror.clone();
            let done_watch = done.clone();
            scope.spawn(move || {
                while !done_watch.load(Ordering::Relaxed) {
                    mirror_watch.store(flag.load(Ordering::Relaxed), Ordering::Relaxed);
                    std::thread::sleep(Duration::from_millis(2));
                }
            });
            set_thread_cancel(Some(mirror.clone()));
            let result = translate_units_inner(
                units,
                provider,
                source_lang,
                target_lang,
                glossary,
                cache_read_paths,
                cache_write_path,
                cache_meta,
                progress,
                cancel,
                Some(&mirror),
            );
            set_thread_cancel(None);
            done.store(true, Ordering::Relaxed);
            result
        })
    } else {
        translate_units_inner(
            units,
            provider,
            source_lang,
            target_lang,
            glossary,
            cache_read_paths,
            cache_write_path,
            cache_meta,
            progress,
            None,
            None,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn translate_units_inner(
    units: &mut [TranslationUnit],
    provider: &dyn TranslationProvider,
    source_lang: &str,
    target_lang: &str,
    glossary: &BTreeMap<String, String>,
    cache_read_paths: &[&Path],
    cache_write_path: Option<&Path>,
    cache_meta: Option<CacheEnvelopeMeta>,
    progress: &mut dyn FnMut(&str, Map<String, Value>),
    cancel: Option<&AtomicBool>,
    mirror: Option<&Arc<AtomicBool>>,
) -> Result<TranslateStats, String> {
    let provider_name = provider.name();
    let original_count = units.len();
    let mut work_units: Vec<TranslationUnit> = Vec::with_capacity(original_count);
    let mut tokens_by_index: Vec<Vec<String>> = Vec::with_capacity(original_count);
    for unit in units.iter() {
        check_cancel(cancel)?;
        let (protected, tokens) = protect_math(&unit.text);
        tokens_by_index.push(tokens);
        let mut work = unit.clone();
        work.text = protected;
        work.target_text = String::new();
        work_units.push(work);
    }

    let mut tasks = plan_tasks(&mut work_units);
    let mut cache =
        TranslationCache::load_from_sources(cache_read_paths, cache_write_path, cache_meta);
    let cache_enabled = cache_write_path.is_some() || !cache_read_paths.is_empty();
    let mut pending: Vec<Task> = Vec::new();
    let mut cache_hits = 0usize;
    let mut single_key_by_index: BTreeMap<usize, String> = BTreeMap::new();
    let mut batch_indices: HashSet<usize> = HashSet::new();
    for mut task in tasks.drain(..) {
        check_cancel(cancel)?;
        if cache_enabled {
            task.cache_key = cache_key(
                provider_name.as_str(),
                source_lang,
                target_lang,
                glossary,
                &task.probe,
            );
            if !task.batch {
                single_key_by_index.insert(task.indices[0], task.cache_key.clone());
            } else {
                for &idx in &task.indices {
                    batch_indices.insert(idx);
                }
            }
            if let Some(cached) = cache.get(&task.cache_key).map(str::to_string) {
                if !looks_like_prompt_leak(&cached) {
                    if task.batch {
                        if let Some(parts) = parse_batch(&cached, task.indices.len()) {
                            if !parts.iter().any(|part| looks_like_prompt_leak(part)) {
                                for (&idx, part) in task.indices.iter().zip(parts.iter()) {
                                    let source = work_units[idx].text.clone();
                                    work_units[idx].target_text = clean_unit_output(part, &source);
                                }
                                cache_hits += 1;
                                continue;
                            }
                        }
                    } else {
                        let idx = task.indices[0];
                        let source = work_units[idx].text.clone();
                        work_units[idx].target_text = clean_unit_output(&cached, &source);
                        cache_hits += 1;
                        continue;
                    }
                }
            }
        }
        pending.push(task);
    }

    let mut batch_fallbacks = 0usize;
    let mut output_fallbacks = 0usize;
    let mut fallback_indices: HashSet<usize> = HashSet::new();
    let pending_count = pending.len();
    if !pending.is_empty() {
        let pending_units: usize = pending.iter().map(|task| task.indices.len()).sum();
        let mut start = Map::new();
        start.insert("count".to_string(), json!(pending_units));
        start.insert("tasks".to_string(), json!(pending.len()));
        start.insert("provider".to_string(), json!(provider_name));
        progress("translate_start", start);

        let workers = env_i64("PAPERFORGE_TRANS_WORKERS", 4).max(1) as usize;
        let total_tasks = pending.len();
        let total_units = pending_units;
        let mut done_tasks = 0usize;
        let mut done_units = 0usize;
        let source_work = work_units.clone();

        let mut apply_task_result =
            |task_idx: usize, result: Result<TaskResult, TaskError>| -> Result<(), String> {
                let task = &pending[task_idx];
                let (parts, cache_value, fallback, failed_members) = match result {
                    Ok(result) => (
                        result.parts,
                        result.cache_value,
                        result.batch_fallback,
                        result.failed_members,
                    ),
                    Err(TaskError::Cancelled) => {
                        cache.save();
                        return Err(CANCELLED_MARKER.to_string());
                    }
                    Err(TaskError::Fatal(message)) => {
                        cache.save();
                        return Err(message);
                    }
                    Err(TaskError::Output(_message)) => {
                        output_fallbacks += 1;
                        for &idx in &task.indices {
                            fallback_indices.insert(idx);
                        }
                        // Fall back to source text rather than aborting the run;
                        // the fallback is not cached.
                        (
                            task.indices
                                .iter()
                                .map(|&idx| work_units[idx].text.clone())
                                .collect::<Vec<String>>(),
                            None,
                            false,
                            Vec::new(),
                        )
                    }
                };
                if !failed_members.is_empty() {
                    output_fallbacks += failed_members.len();
                    for &idx in &failed_members {
                        fallback_indices.insert(idx);
                    }
                }
                if parts.len() != task.indices.len() {
                    return Err(format!(
                        "provider returned {} translations for {} units",
                        parts.len(),
                        task.indices.len()
                    ));
                }
                if fallback {
                    batch_fallbacks += 1;
                    if cache_enabled {
                        for (&idx, target) in task.indices.iter().zip(parts.iter()) {
                            if !failed_members.contains(&idx) && !looks_like_prompt_leak(target) {
                                let unit_key = cache_key(
                                    provider_name.as_str(),
                                    source_lang,
                                    target_lang,
                                    glossary,
                                    &work_units[idx],
                                );
                                cache.put(unit_key, target.clone());
                            }
                        }
                        cache.save_if_due();
                    }
                }
                for (&idx, target) in task.indices.iter().zip(parts.iter()) {
                    work_units[idx].target_text = target.clone();
                }
                if cache_enabled {
                    if let Some(value) = cache_value {
                        cache.put(task.cache_key.clone(), value);
                        cache.save_if_due();
                    }
                }
                done_tasks += 1;
                done_units += task.indices.len();
                let mut event = Map::new();
                event.insert("done".to_string(), json!(done_tasks));
                event.insert("tasks".to_string(), json!(total_tasks));
                event.insert("units_done".to_string(), json!(done_units));
                event.insert("units_total".to_string(), json!(total_units));
                progress("translate_progress", event);
                Ok(())
            };

        if workers > 1 && pending.len() > 1 {
            let thread_count = workers.min(pending.len());
            let next_idx = AtomicUsize::new(0);
            let abort = AtomicBool::new(false);
            let (tx, rx) = mpsc::channel::<(usize, Result<TaskResult, TaskError>)>();
            let mut fatal_err: Option<String> = None;

            std::thread::scope(|scope| {
                for _ in 0..thread_count {
                    let tx_w = tx.clone();
                    let mirror_w = mirror.cloned();
                    let next_ref = &next_idx;
                    let abort_ref = &abort;
                    let pending_ref = &pending;
                    let source_ref = &source_work;
                    scope.spawn(move || {
                        set_thread_cancel(mirror_w);
                        loop {
                            if abort_ref.load(Ordering::Relaxed) || check_cancel(cancel).is_err() {
                                break;
                            }
                            let ti = next_ref.fetch_add(1, Ordering::Relaxed);
                            if ti >= pending_ref.len() {
                                break;
                            }
                            let res = run_task(
                                &pending_ref[ti],
                                source_ref,
                                provider,
                                source_lang,
                                target_lang,
                                glossary,
                                cancel,
                            );
                            let is_abort =
                                matches!(res, Err(TaskError::Cancelled) | Err(TaskError::Fatal(_)));
                            if tx_w.send((ti, res)).is_err() || is_abort {
                                if is_abort {
                                    abort_ref.store(true, Ordering::Relaxed);
                                }
                                break;
                            }
                        }
                        set_thread_cancel(None);
                    });
                }
                drop(tx);
                for (ti, res) in rx {
                    if let Err(err) = apply_task_result(ti, res) {
                        abort.store(true, Ordering::Relaxed);
                        fatal_err = Some(err);
                        break;
                    }
                }
            });

            if let Some(err) = fatal_err {
                return Err(err);
            }
            if done_tasks < total_tasks {
                cache.save();
                check_cancel(cancel)?;
            }
        } else {
            for (ti, task) in pending.iter().enumerate() {
                if check_cancel(cancel).is_err() {
                    cache.save();
                    return Err(CANCELLED_MARKER.to_string());
                }
                let res = run_task(
                    task,
                    &source_work,
                    provider,
                    source_lang,
                    target_lang,
                    glossary,
                    cancel,
                );
                apply_task_result(ti, res)?;
            }
        }
        cache.save();
        let mut done_event = Map::new();
        done_event.insert("count".to_string(), json!(pending_units));
        progress("translate_done", done_event);
    }

    // Last-resort recovery for local/specialized MT models that mangle
    // `⟦MATHn⟧` placeholders: retry any math-protected fallback unit once with
    // its unprotected original text rather than leaving the entire paragraph
    // untranslated in English.
    if !fallback_indices.is_empty() {
        let mut recovered: Vec<usize> = Vec::new();
        for &idx in &fallback_indices {
            if check_cancel(cancel).is_err() {
                cache.save();
                return Err(CANCELLED_MARKER.to_string());
            }
            if !work_units[idx].text.contains("⟦MATH") {
                continue;
            }
            let mut plain_unit = work_units[idx].clone();
            plain_unit.text = units[idx].text.clone();
            if let Ok(parts) = provider.translate(
                std::slice::from_ref(&plain_unit),
                source_lang,
                target_lang,
                glossary,
            ) {
                if let Some(raw) = parts.into_iter().next() {
                    let cleaned = clean_unit_output(&raw, &plain_unit.text);
                    if !cleaned.is_empty()
                        && !looks_like_prompt_leak(&cleaned)
                        && !needs_retranslate(&plain_unit.text, &cleaned, target_lang)
                    {
                        work_units[idx].target_text = cleaned.clone();
                        recovered.push(idx);
                        if cache_enabled {
                            let unit_key = cache_key(
                                provider_name.as_str(),
                                source_lang,
                                target_lang,
                                glossary,
                                &work_units[idx],
                            );
                            cache.put(unit_key, cleaned);
                        }
                    }
                }
            }
        }
        if !recovered.is_empty() {
            for idx in recovered {
                fallback_indices.remove(&idx);
                output_fallbacks = output_fallbacks.saturating_sub(1);
            }
            if cache_enabled {
                cache.save();
            }
        }
    }

    let mut retranslated = 0usize;
    for (idx, work_unit) in work_units.iter_mut().enumerate() {
        if check_cancel(cancel).is_err() {
            cache.save();
            return Err(CANCELLED_MARKER.to_string());
        }
        if fallback_indices.contains(&idx) {
            continue;
        }
        let (source, target) = (work_unit.text.clone(), work_unit.target_text.clone());
        if !needs_retranslate(&source, &target, target_lang) {
            continue;
        }
        if check_cancel(cancel).is_err() {
            cache.save();
            return Err(CANCELLED_MARKER.to_string());
        }
        let mut generic = work_unit.clone();
        generic.kind = "paragraph".to_string();
        generic.role = "body_paragraph".to_string();
        generic.context = String::new();
        let parts = match provider.translate(
            std::slice::from_ref(&generic),
            source_lang,
            target_lang,
            glossary,
        ) {
            Ok(parts) => parts,
            Err(message) => {
                if is_output_error(&message) {
                    continue;
                }
                cache.save();
                return Err(if message == CANCELLED_MARKER {
                    CANCELLED_MARKER.to_string()
                } else {
                    message
                });
            }
        };
        if check_cancel(cancel).is_err() {
            cache.save();
            return Err(CANCELLED_MARKER.to_string());
        }
        let Some(raw) = parts.into_iter().next() else {
            cache.save();
            return Err("provider returned 0 translations for 1 units".to_string());
        };
        let cleaned = clean_unit_output(&raw, &source);
        if !needs_retranslate(&source, &cleaned, target_lang) {
            work_unit.target_text = cleaned.clone();
            retranslated += 1;
            if cache_enabled && !batch_indices.contains(&idx) {
                if let Some(key) = single_key_by_index.get(&idx) {
                    cache.put(key.clone(), cleaned);
                    cache.save_if_due();
                }
            }
        }
    }
    cache.save_final();

    let mut math_tokens = 0usize;
    let mut missing_math = 0usize;
    for (idx, original) in units.iter_mut().enumerate() {
        let tokens = &tokens_by_index[idx];
        let (restored, restored_count) =
            restore_math_with_count(&work_units[idx].target_text, tokens);
        let normalized = normalize_inline_latex(&restored);
        math_tokens += tokens.len();
        missing_math += tokens.len().saturating_sub(restored_count);
        original.target_text = if is_zh_target(target_lang) {
            to_simplified_chinese(&normalized)
        } else {
            normalized
        };
    }

    let planned_tasks = pending_count + cache_hits;
    Ok(TranslateStats {
        provider: provider_name,
        tasks: planned_tasks,
        cache_hits,
        provider_calls: pending_count + batch_fallbacks + retranslated,
        batch_fallbacks,
        output_fallbacks,
        retranslated,
        source_chars: units.iter().map(|unit| char_count(&unit.text)).sum(),
        target_chars: units.iter().map(|unit| char_count(&unit.target_text)).sum(),
        math_tokens,
        missing_math,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_think_blocks_and_slash_think_tokens() {
        let raw = "  <think>\nreasoning step 1\n</think>\n最终译文。";
        assert_eq!(strip_think_artifacts(raw), "最终译文。");
        let qwen = "<THINK>internal trace</THINK>结果";
        assert_eq!(strip_think_artifacts(qwen), "结果");
        assert_eq!(strip_think_artifacts("无思考标签"), "无思考标签");
        assert_eq!(strip_think_artifacts("2.5 细胞培养 /think"), "2.5 细胞培养");
        assert_eq!(
            strip_think_artifacts("/no_think 2.11 统计分析 /think"),
            "2.11 统计分析"
        );
        assert_eq!(
            ollama_native_chat_url("http://127.0.0.1:11434/v1"),
            "http://127.0.0.1:11434/api/chat"
        );
        assert!(is_ollama_base_url("http://127.0.0.1:11434/v1"));
        assert!(!is_ollama_base_url("https://api.openai.com/v1"));
    }

    #[test]
    fn detects_and_strips_en_zh_duplication_and_hallucinated_table_headers() {
        let src = "After 8 and 12 weeks of implantation of specimens at joint defects, all rabbits were sacrificed and the operated distal femur condyles were harvested.";
        let dup = "After 8 and 12 weeks of implantation of specimens at joint defects, all rabbits were sacrificed and the operated distal femur condyles were harvested. 植入 8 周和 12 周后，所有兔子均被处死并获取股骨远端髁标本。";
        assert!(has_en_zh_duplication(src, dup));
        let cleaned = strip_verbatim_en_prefix(src, dup);
        assert!(cleaned.starts_with("植入 8 周"), "got: {cleaned}");
        assert!(!cleaned.contains("After 8 and 12 weeks"));

        let hdr = TranslationUnit {
            unit_id: "u30".into(),
            kind: "table_cell".into(),
            role: "table_cell".into(),
            text: "Gene symbol Sequence".into(),
            ..Default::default()
        };
        let hall = "基因符号 序列 本研究通过化学合成方法制备了磁性纳米水凝胶，其结构由聚乙烯亚胺（PEI）和磁性纳米粒子组成。通过动态光散射技术测定其尺寸分布。";
        assert!(is_hallucinated_length(&hdr, hall, "zh"));
        assert!(!is_hallucinated_length(&hdr, "基因符号 序列", "zh"));
    }

    #[test]
    fn safe_duration_secs_handles_non_finite_and_negative() {
        assert_eq!(
            safe_duration_secs(f64::NAN, 15.0, 15.0),
            Duration::from_secs(15)
        );
        assert_eq!(
            safe_duration_secs(f64::INFINITY, 15.0, 15.0),
            Duration::from_secs(15)
        );
        assert_eq!(
            safe_duration_secs(-3.0, 10.0, 15.0),
            Duration::from_secs(10)
        );
        assert_eq!(
            safe_duration_secs(999.0, 10.0, 15.0),
            Duration::from_secs(15)
        );
    }

    #[test]
    fn http_error_prefixes_are_sdk_friendly() {
        assert!(format_http_error(429, "slow down").starts_with("rate limited: HTTP 429"));
        assert!(format_http_error(401, "bad key").starts_with("auth error: HTTP 401"));
        assert!(format_http_error(403, "denied").starts_with("auth error: HTTP 403"));
        assert!(format_http_error(408, "wait").starts_with("timeout: HTTP 408"));
        assert!(format_http_error(504, "gw").starts_with("timeout: HTTP 504"));
        assert!(format_http_error(502, "bad gw").starts_with("network error: HTTP 502"));
    }

    struct BatchFailingProvider;
    impl TranslationProvider for BatchFailingProvider {
        fn name(&self) -> String {
            "mock:batch-fail".to_string()
        }
        fn translate(
            &self,
            units: &[TranslationUnit],
            _source_lang: &str,
            _target_lang: &str,
            _glossary: &BTreeMap<String, String>,
        ) -> Result<Vec<String>, String> {
            let mut out = Vec::with_capacity(units.len());
            for u in units {
                if u.text.contains("<p>") {
                    return Err(
                        "provider returned invalid translation after output retries (missing math tokens; unit batch)"
                            .to_string(),
                    );
                }
                out.push(format!("译文：{}", u.text));
            }
            Ok(out)
        }
    }

    #[test]
    fn batch_output_error_falls_back_to_per_unit_translation() {
        let mut units = vec![
            TranslationUnit {
                unit_id: "u1".into(),
                kind: "paragraph".into(),
                role: "body_paragraph".into(),
                text: "First paragraph about piezoelectric cartilage scaffolds.".into(),
                block_ids: vec!["p2:5".into()],
                ..Default::default()
            },
            TranslationUnit {
                unit_id: "u2".into(),
                kind: "paragraph".into(),
                role: "body_paragraph".into(),
                text: "Second paragraph about photothermal anti-angiogenesis.".into(),
                block_ids: vec!["p2:6".into()],
                ..Default::default()
            },
        ];
        let provider = BatchFailingProvider;
        let mut noop = |_: &str, _: Map<String, Value>| {};
        let stats = translate_units(
            &mut units,
            &provider,
            "en",
            "zh",
            &BTreeMap::new(),
            None,
            &mut noop,
            None,
        )
        .unwrap();
        assert_eq!(stats.batch_fallbacks, 1);
        assert_eq!(stats.output_fallbacks, 0);
        assert!(units[0].target_text.starts_with("译文：First paragraph"));
        assert!(units[1].target_text.starts_with("译文：Second paragraph"));
    }

    #[test]
    fn streams_translate_progress_incrementally_and_detects_loopback() {
        assert!(is_loopback_base_url("http://127.0.0.1:11434/v1"));
        assert!(is_loopback_base_url("http://localhost:11434/v1"));
        assert!(is_loopback_base_url("http://[::1]:11434/v1"));
        assert!(!is_loopback_base_url("https://api.deepseek.com/v1"));

        let mut units = vec![
            TranslationUnit {
                unit_id: "h1".into(),
                kind: "heading".into(),
                role: "section_heading".into(),
                text: "1 | Introduction".into(),
                block_ids: vec!["p1:1".into()],
                ..Default::default()
            },
            TranslationUnit {
                unit_id: "h2".into(),
                kind: "heading".into(),
                role: "section_heading".into(),
                text: "2 | Results".into(),
                block_ids: vec!["p2:1".into()],
                ..Default::default()
            },
            TranslationUnit {
                unit_id: "h3".into(),
                kind: "heading".into(),
                role: "section_heading".into(),
                text: "3 | Conclusion".into(),
                block_ids: vec!["p3:1".into()],
                ..Default::default()
            },
        ];
        let provider = MockProvider;
        let mut progress_dones: Vec<u64> = Vec::new();
        let mut on_progress = |name: &str, payload: Map<String, Value>| {
            if name == "translate_progress" {
                if let Some(d) = payload.get("done").and_then(Value::as_u64) {
                    progress_dones.push(d);
                }
            }
        };
        let stats = translate_units(
            &mut units,
            &provider,
            "en",
            "zh",
            &BTreeMap::new(),
            None,
            &mut on_progress,
            None,
        )
        .unwrap();
        assert_eq!(stats.tasks, 3);
        assert_eq!(progress_dones, vec![1, 2, 3]);
    }
}
