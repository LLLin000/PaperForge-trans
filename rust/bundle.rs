//! Read a PaperForge-ocr DocumentBundle into typed blocks + float regions.
//!
//! Port of `src/paperforge_trans/bundle.py`: L4 committed blocks
//! (`derived/resolved_document.json` / `blocks.structured.jsonl`) provide
//! roles, reading order and figure/table ownership; L2 native PDF evidence
//! (`evidence/document_evidence.json`) provides per-block text spans, glyph
//! geometry and font sizes. When evidence spans exist they are the geometric
//! source of truth; provider text is the fallback / cleaner prose.
//!
//! Deviation from the Python original (bug fix, per its own comment): the
//! structured-row bbox fallback checks `isinstance(..., dict)` but unpacks a
//! plain list; in practice it never fires. Here list bboxes from
//! `blocks.structured.jsonl` are honoured as provider-space coordinates.

use crate::models::{role_in, Block, FloatRegion, Rect, BODY_ROLES, FLOAT_ROLES, TRANSLATE_ROLES};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::LazyLock;

#[derive(Clone, Debug, Default)]
pub struct LoadedBundle {
    pub doc_id: String,
    pub page_sizes: BTreeMap<u32, (f64, f64)>,
    pub blocks: Vec<Block>,
    pub floats: Vec<FloatRegion>,
    pub warnings: Vec<String>,
}

const DEFAULT_PAGE: (f64, f64) = (595.276, 790.866);

fn re_ctrl() -> &'static regex::Regex {
    static RE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"[\x00-\x08\x0b\x0c\x0e-\x1f]").unwrap());
    &RE
}
fn re_sup_sub_tags() -> &'static regex::Regex {
    static RE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?i)</?(?:sup|sub)>").unwrap());
    &RE
}
fn re_word_spaces() -> &'static regex::Regex {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"[ \t]+").unwrap());
    &RE
}
fn re_caption_label() -> &'static regex::Regex {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?i)^\s*((?:fig(?:ure)?\.?|table)\s*[A-Za-z0-9一二三四五六七八九十]+)")
            .unwrap()
    });
    &RE
}
fn re_footnote_unknown() -> &'static regex::Regex {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"^\s*(?:\$\s*\^\s*(?:\{[^}]*\}|[*∗†‡\d])\s*\$|[†‡*∗]|\\dagger|\\ddagger)",
        )
        .unwrap()
    });
    &RE
}
fn re_bullet() -> &'static regex::Regex {
    static RE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\\bullet\b|^\s*[•·]").unwrap());
    &RE
}
fn re_word3() -> &'static regex::Regex {
    static RE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"[A-Za-z]{3,}").unwrap());
    &RE
}
fn re_author_institution() -> &'static regex::Regex {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"\b(?:University|Universit[äé]|Institute|Institut|Department|Hospital|Laboratory|School|College|Center|Centre|Academy|Foundation)\b").unwrap()
    });
    &RE
}
fn re_sup_tag() -> &'static regex::Regex {
    static RE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?i)<sup[^>]*>").unwrap());
    &RE
}
fn re_sentence_sep() -> &'static regex::Regex {
    static RE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"[.!?。！？]\s").unwrap());
    &RE
}
fn re_sup_elem() -> &'static regex::Regex {
    static RE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?is)<sup[^>]*>.*?</sup>").unwrap());
    &RE
}
fn re_md_phd_author() -> &'static regex::Regex {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"\b(?:MD|PhD|M\.D\.|Ph\.D\.|MPH|MS|MSc|DO|MBBS|DDS|PharmD)\b").unwrap()
    });
    &RE
}
fn re_author_split() -> &'static regex::Regex {
    static RE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r",|&|\band\b").unwrap());
    &RE
}

// ---- Python-value helpers (serde_json::Value stands in for `Any`) ----

fn get<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.as_object().and_then(|m| m.get(key))
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|f| f != 0.0).unwrap_or(false),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// Python `a or b or c`: first truthy value, else the last one.
fn or_chain<'a>(vals: &[Option<&'a Value>]) -> Option<&'a Value> {
    for v in vals {
        if truthy(*v) {
            return *v;
        }
    }
    vals.last().copied().flatten()
}

fn py_str(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => if *b { "True" } else { "False" }.to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => other.to_string(),
    }
}

fn to_f64(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
        Some(Value::Bool(b)) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

/// Python `int(v)` (truncates floats, rejects "3.0"); None on failure.
fn to_int(v: Option<&Value>) -> Option<i64> {
    match v {
        Some(Value::Number(n)) => n.as_f64().map(|f| f as i64),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
        Some(Value::Bool(b)) => Some(if *b { 1 } else { 0 }),
        _ => None,
    }
}

fn int_or(v: Option<&Value>, default: i64) -> i64 {
    // Python: int(v or default) inside try/except falls back on failure.
    let cand = if truthy(v) { v } else { None };
    to_int(cand).unwrap_or(default)
}

fn f64_or(v: Option<&Value>, default: f64) -> f64 {
    to_f64(v).unwrap_or(default)
}

fn char_len(s: &str) -> usize {
    s.chars().count()
}

fn take_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn median(mut xs: Vec<f64>) -> Option<f64> {
    if xs.is_empty() {
        return None;
    }
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mid = xs.len() / 2;
    if xs.len() % 2 == 1 {
        Some(xs[mid])
    } else {
        Some((xs[mid - 1] + xs[mid]) / 2.0)
    }
}

// ---- text helpers ----

fn sanitize_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\u{FB00}' => out.push_str("ff"),
            '\u{FB01}' => out.push_str("fi"),
            '\u{FB02}' => out.push_str("fl"),
            '\u{FB03}' => out.push_str("ffi"),
            '\u{FB04}' => out.push_str("ffl"),
            '\u{00AD}' => {}
            _ => out.push(ch),
        }
    }
    re_ctrl().replace_all(&out, "").into_owned()
}

fn re_latex_sup() -> &'static regex::Regex {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"\$\s*\^\s*\{[^$}]*\}\s*\$|\$\s*\^\s*[^\s$]+\s*\$|\^\s*\{[^}]*\}")
            .unwrap()
    });
    &RE
}

fn re_orcid_marker() -> &'static regex::Regex {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)\(\s*(?:orcid\s*[:：]?\s*)?0000-000[1-9]-\d{4}-\d{3}[\dX]\s*\)|\borcid\s*[:：]?\s*(?:https?://orcid\.org/)?0000-000[1-9]-\d{4}-\d{3}[\dX]\b|\b0000-000[1-9]-\d{4}-\d{3}[\dX]\b|\(\s*orcid\s*\)",
        )
        .unwrap()
    });
    &RE
}

fn re_orcid_badge() -> &'static regex::Regex {
    static RE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\b(?:iD|ORCID)\b").unwrap());
    &RE
}

fn re_unicode_sup() -> &'static regex::Regex {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"[\u{00B9}\u{00B2}\u{00B3}\u{2070}\u{2074}-\u{2079}\u{1D43}-\u{1D5B}\u{2071}\u{207F}\u{02D2}]+").unwrap()
    });
    &RE
}

fn re_non_author_prefix() -> &'static regex::Regex {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)^\s*(?:abstract|summary|introduction|background|purpose|objectives?|aims?|methods?|materials\s+and\s+methods|patients\s+and\s+methods|results?|findings?|conclusions?|discussion|interpretation|significance|keywords?|key\s+words|index\s+terms|highlights?|graphical\s+abstract|table\s+\d|fig(?:ure)?\.?\s+\d|received\b|accepted\b|published\b|revised\b|copyright\b|©|doi\s*[:：]|https?://|correspondence\b|funding\b|acknowledg)",
        )
        .unwrap()
    });
    &RE
}

fn re_trial_or_model_code() -> &'static regex::Regex {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        // Hyphenated alphanumeric codes (KEYNOTE-024, COVID-19, ACTT-1, ResNet-50, GPT-4)
        // or ALL-CAPS/CamelCase+2+ digits (IMpower150, CheckMate067) are NEVER personal names.
        regex::Regex::new(r"\b[A-Za-z][A-Za-z0-9]*-\d+[A-Za-z0-9]*\b|\b[A-Z]{2,}[a-z]*\d{2,}\b|\b[A-Za-z]+[A-Z][a-z]+\d{2,}\b").unwrap()
    });
    &RE
}

fn re_sentence_period() -> &'static regex::Regex {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        // A period immediately following 2+ lowercase letters (e.g. "demonstrated.", "models.").
        // Single-letter initials ("J. Doe", "A. B. Smith") and short abbreviations ("Jr.", "Sr.",
        // "St.", "Dr.", "M.D.", "Ph.D.") are checked separately so initials are never rejected.
        regex::Regex::new(r"([A-Za-z]{2,})\.(?:\s|$)").unwrap()
    });
    &RE
}

fn re_affil_digits() -> &'static regex::Regex {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        // Affiliation indices after a comma or space (e.g. `Zhang,1,2`, `Chen,1*`, `Tanaka,2`, `Smith 2`).
        // Restricted to 1-2 digit indices (1..=39) so 4-digit years like `2025` are not matched.
        regex::Regex::new(
            r"(?:,\s*|\s+)(?:[1-3]?\d)(?:\s*[,，\-–]\s*[1-3]?\d)*(?:\s*[*†‡§¶‖#∗✉⊥∥]+)?(?:\s|$|[,;•·])",
        )
        .unwrap()
    });
    &RE
}

fn re_trailing_affil_attached() -> &'static regex::Regex {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        // Directly attached digits/symbols after a surname (`Smith3`, `Chen1*`, `Zhang*,1,2`, `Tanaka1,†`).
        regex::Regex::new(
            r"([A-Za-z\u{00C0}-\u{024F}\u{1E00}-\u{1EFF}])(?:[*†‡§¶‖#∗✉⊥∥]+(?:[,，]?\s*[1-3]?\d)*|[1-3]?\d(?:\s*[,，]\s*[1-3]?\d)*(?:\s*[*†‡§¶‖#∗✉⊥∥]+)?)(?:\s|$|[,;•·])",
        )
        .unwrap()
    });
    &RE
}

fn re_degree_suffix() -> &'static regex::Regex {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)(?:,\s*|\s+)\b(?:jr\.?|sr\.?|ii|iii|iv|m\.?d\.?|ph\.?d\.?|mph|ms|msc|do|mbbs|dds|pharmd|facs|frcp)\b",
        )
        .unwrap()
    });
    &RE
}

fn re_author_and_sep() -> &'static regex::Regex {
    static RE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?i)(?:^|[\s,\x1f]+)(?:and|&)\s+").unwrap());
    &RE
}

fn re_joined_initials() -> &'static regex::Regex {
    static RE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"([A-Z]\.)([A-Z\u{00C0}-\u{024F}])").unwrap());
    &RE
}

fn is_nobiliary_particle(word: &str) -> bool {
    matches!(
        word,
        "van"
            | "von"
            | "de"
            | "del"
            | "della"
            | "da"
            | "di"
            | "du"
            | "la"
            | "le"
            | "der"
            | "den"
            | "ter"
            | "ten"
            | "ben"
            | "bin"
            | "ibn"
            | "al"
            | "el"
            | "zu"
            | "zum"
            | "zur"
            | "dos"
            | "das"
            | "do"
    )
}

fn is_non_author_word(lower: &str) -> bool {
    matches!(
        lower,
        // Determiners, pronouns, conjunctions, prepositions
        "the"
            | "a"
            | "an"
            | "this"
            | "that"
            | "these"
            | "those"
            | "our"
            | "we"
            | "they"
            | "their"
            | "its"
            | "it"
            | "here"
            | "which"
            | "who"
            | "whose"
            | "where"
            | "when"
            | "while"
            | "although"
            | "however"
            | "because"
            | "therefore"
            | "thus"
            | "moreover"
            | "furthermore"
            | "for"
            | "of"
            | "in"
            | "on"
            | "to"
            | "with"
            | "from"
            | "by"
            | "at"
            | "into"
            | "through"
            | "across"
            | "between"
            | "among"
            | "under"
            | "over"
            | "via"
            | "using"
            | "based"
            | "toward"
            | "towards"
            | "during"
            | "after"
            | "before"
            | "without"
            | "within"
            | "against"
            | "about"
            | "as"
            | "all"
            | "you"
            // Common verbs / auxiliaries
            | "is"
            | "are"
            | "was"
            | "were"
            | "be"
            | "been"
            | "being"
            | "have"
            | "has"
            | "had"
            | "does"
            | "did"
            | "can"
            | "could"
            | "will"
            | "would"
            | "might"
            | "must"
            | "shall"
            | "should"
            | "show"
            | "shows"
            | "showed"
            | "shown"
            | "demonstrate"
            | "demonstrates"
            | "demonstrated"
            | "present"
            | "presents"
            | "presented"
            | "propose"
            | "proposes"
            | "proposed"
            | "report"
            | "reports"
            | "reported"
            | "reveal"
            | "reveals"
            | "revealed"
            | "suggest"
            | "suggests"
            | "suggested"
            | "indicate"
            | "indicates"
            | "indicated"
            | "provide"
            | "provides"
            | "provided"
            | "enable"
            | "enables"
            | "enabled"
            | "achieve"
            | "achieves"
            | "achieved"
            | "improve"
            | "improves"
            | "improved"
            | "develop"
            | "develops"
            | "developed"
            | "investigate"
            | "investigates"
            | "investigated"
            | "analyze"
            | "analyzes"
            | "analyzed"
            | "evaluate"
            | "evaluates"
            | "evaluated"
            | "compare"
            | "compares"
            | "compared"
            | "predict"
            | "predicts"
            | "predicted"
            | "identify"
            | "identifies"
            | "identified"
            | "require"
            | "requires"
            | "required"
            | "remain"
            | "remains"
            | "remained"
            | "affect"
            | "affects"
            | "affected"
            | "include"
            | "includes"
            | "included"
            | "contain"
            | "contains"
            | "contained"
            | "observe"
            | "observes"
            | "observed"
            | "find"
            | "finds"
            | "found"
            | "use"
            | "uses"
            | "used"
            | "make"
            | "makes"
            | "made"
            | "exhibit"
            | "exhibits"
            | "exhibited"
            | "yield"
            | "yields"
            | "yielded"
            | "enhance"
            | "enhances"
            | "enhanced"
            | "reduce"
            | "reduces"
            | "reduced"
            | "increase"
            | "increases"
            | "increased"
            | "cause"
            | "causes"
            | "caused"
            | "result"
            | "results"
            | "resulted"
            | "need"
            | "needs"
            | "needed"
            | "recommend"
            | "recommends"
            | "recommended"
            | "studied"
            | "tested"
            | "measured"
            | "designed"
            | "trained"
            | "generated"
            | "performed"
            | "conducted"
            | "assessed"
            | "validated"
            | "confirmed"
            | "associated"
            | "related"
            // Common academic / title / institution / clinical-trial nouns & adjectives
            | "abstract"
            | "introduction"
            | "background"
            | "methods"
            | "discussion"
            | "conclusion"
            | "conclusions"
            | "keywords"
            | "learning"
            | "deep"
            | "neural"
            | "network"
            | "networks"
            | "model"
            | "models"
            | "modeling"
            | "quantum"
            | "computing"
            | "machine"
            | "artificial"
            | "intelligence"
            | "materials"
            | "material"
            | "discovery"
            | "synthesis"
            | "characterization"
            | "application"
            | "applications"
            | "analysis"
            | "imaging"
            | "segmentation"
            | "classification"
            | "detection"
            | "prediction"
            | "recognition"
            | "generation"
            | "optimization"
            | "design"
            | "method"
            | "approach"
            | "approaches"
            | "framework"
            | "system"
            | "systems"
            | "algorithm"
            | "algorithms"
            | "architecture"
            | "architectures"
            | "transformer"
            | "transformers"
            | "attention"
            | "mechanism"
            | "mechanisms"
            | "survey"
            | "review"
            | "study"
            | "studies"
            | "trial"
            | "trials"
            | "cohort"
            | "cohorts"
            | "clinical"
            | "medical"
            | "medicine"
            | "patient"
            | "patients"
            | "disease"
            | "diseases"
            | "cancer"
            | "tumor"
            | "therapy"
            | "treatment"
            | "diagnosis"
            | "prognosis"
            | "survival"
            | "virus"
            | "cell"
            | "cells"
            | "protein"
            | "proteins"
            | "gene"
            | "genes"
            | "genome"
            | "genomic"
            | "molecule"
            | "molecules"
            | "molecular"
            | "chemical"
            | "chemistry"
            | "physics"
            | "biology"
            | "biological"
            | "energy"
            | "storage"
            | "battery"
            | "batteries"
            | "solar"
            | "catalyst"
            | "catalysis"
            | "nanotube"
            | "nanotubes"
            | "graphene"
            | "oxide"
            | "perovskite"
            | "polymer"
            | "polymers"
            | "composite"
            | "composites"
            | "membrane"
            | "interface"
            | "surface"
            | "structure"
            | "structures"
            | "property"
            | "properties"
            | "performance"
            | "efficiency"
            | "stability"
            | "dynamics"
            | "mechanics"
            | "optics"
            | "photonics"
            | "electronics"
            | "semiconductor"
            | "device"
            | "devices"
            | "sensor"
            | "sensors"
            | "robot"
            | "robotics"
            | "language"
            | "vision"
            | "speech"
            | "multimodal"
            | "foundation"
            | "large"
            | "small"
            | "novel"
            | "efficient"
            | "robust"
            | "scalable"
            | "unified"
            | "adaptive"
            | "dynamic"
            | "automated"
            | "automatic"
            | "interactive"
            | "distributed"
            | "federated"
            | "generative"
            | "contrastive"
            | "human"
            | "global"
            | "national"
            | "international"
            | "university"
            | "institute"
            | "institutes"
            | "department"
            | "hospital"
            | "laboratory"
            | "center"
            | "centre"
            | "school"
            | "college"
            | "academy"
            | "biobank"
            | "health"
            | "heart"
            | "respiratory"
            | "influenza"
            | "syncytial"
            | "syndrome"
            | "covid"
            | "vaccine"
            | "drug"
            | "drugs"
            | "tissue"
            | "brain"
            | "blood"
            | "data"
            | "dataset"
            | "benchmark"
            | "evaluation"
            | "metric"
            | "metrics"
            | "experiment"
            | "experiments"
            | "simulation"
            | "simulations"
            | "theory"
            | "theoretical"
            | "experimental"
            | "computational"
            | "quantitative"
            | "qualitative"
            | "statistical"
            | "bayesian"
            | "stochastic"
            | "nonlinear"
            | "spatial"
            | "temporal"
            | "spectral"
            | "thermal"
            | "magnetic"
            | "electric"
            | "electrical"
            | "optical"
            | "mechanical"
            | "structural"
            | "functional"
            | "researchers"
            | "research"
            | "guidelines"
            | "randomized"
            | "residual"
            | "image"
            | "carbon"
            | "mxene"
            | "nurses"
            | "solidarity"
            | "recovery"
    )
}

fn is_forbidden_acronym(token: &str) -> bool {
    matches!(
        token,
        "AI" | "ML"
            | "DL"
            | "LLM"
            | "LLMS"
            | "NLP"
            | "CV"
            | "MRI"
            | "CT"
            | "PET"
            | "DNA"
            | "RNA"
            | "COVID"
            | "SARS"
            | "HIV"
            | "USA"
            | "UK"
            | "EU"
            | "NIH"
            | "WHO"
            | "FDA"
            | "MIT"
            | "IEEE"
            | "ACM"
            | "RSNA"
            | "MDPI"
            | "PDF"
            | "OCR"
            | "ORCID"
            | "KEYNOTE"
            | "RECOVERY"
            | "SOLIDARITY"
            | "ACTT"
    )
}

fn is_initial_token(tok: &str) -> bool {
    // Matches `J.`, `A.`, `Ch.`, `J.-H.`, `A.-B.`
    if !tok.ends_with('.') {
        return false;
    }
    let parts: Vec<&str> = tok.split('-').collect();
    if parts.is_empty() || parts.len() > 2 {
        return false;
    }
    parts.iter().all(|part| {
        let Some(stem) = part.strip_suffix('.') else {
            return false;
        };
        let chars: Vec<char> = stem.chars().collect();
        match chars.len() {
            1 => chars[0].is_uppercase(),
            2 => chars[0].is_uppercase() && chars[1].is_lowercase(),
            _ => false,
        }
    })
}

fn is_capitalized_name_word(tok: &str) -> bool {
    let chars: Vec<char> = tok.chars().collect();
    if chars.len() < 2 || chars.len() > 24 {
        return false;
    }
    if !chars[0].is_uppercase() {
        return false;
    }
    if !chars
        .iter()
        .all(|c| c.is_alphabetic() || matches!(c, '-' | '\'' | '’'))
    {
        return false;
    }
    if tok.starts_with('-') || tok.ends_with('-') || tok.starts_with('\'') || tok.ends_with('\'') {
        return false;
    }
    // Must have at least one lowercase letter (all-caps surnames handled separately).
    if !chars.iter().any(|c| c.is_lowercase()) {
        return false;
    }
    // Reject mixed camelCase starting with 2+ uppercase like `IMpower` unless Scottish/Irish (`Mc`/`Mac`).
    if chars.len() >= 3
        && chars[0].is_uppercase()
        && chars[1].is_uppercase()
        && !tok.starts_with("Mc")
        && !tok.starts_with("Mac")
    {
        return false;
    }
    // Check sub-parts split by hyphen against stoplist too.
    for sub in tok.split(['-', '\'', '’']) {
        if sub.is_empty() {
            return false;
        }
        if is_non_author_word(&sub.to_ascii_lowercase()) {
            return false;
        }
    }
    true
}

fn is_allcaps_surname(tok: &str) -> bool {
    let chars: Vec<char> = tok.chars().collect();
    if chars.len() < 2 || chars.len() > 20 || is_forbidden_acronym(tok) {
        return false;
    }
    if is_non_author_word(&tok.to_ascii_lowercase()) {
        return false;
    }
    chars.iter().all(|c| c.is_uppercase() || *c == '-')
        && !tok.starts_with('-')
        && !tok.ends_with('-')
}

fn is_plausible_person_name(segment: &str) -> (bool, bool) {
    let expanded = re_joined_initials()
        .replace_all(segment.trim(), "$1 $2")
        .into_owned();
    let expanded = re_joined_initials()
        .replace_all(&expanded, "$1 $2")
        .into_owned();
    let raw_tokens: Vec<&str> = expanded
        .split_whitespace()
        .map(|t| t.trim_matches(|c: char| matches!(c, ',' | ';' | '(' | ')')))
        .filter(|t| !t.is_empty())
        .collect();
    if raw_tokens.len() < 2 || raw_tokens.len() > 5 {
        return (false, false);
    }

    let mut has_real_surname_or_given = false;
    let mut has_non_allcaps = false;
    let mut has_initial = false;

    for (idx, &tok) in raw_tokens.iter().enumerate() {
        if is_initial_token(tok) {
            has_initial = true;
            has_non_allcaps = true;
            continue;
        }
        // Single-letter uppercase middle initial without period (`John A Smith`).
        if tok.chars().count() == 1
            && tok.chars().next().is_some_and(char::is_uppercase)
            && idx > 0
            && idx + 1 < raw_tokens.len()
        {
            has_initial = true;
            has_non_allcaps = true;
            continue;
        }
        let lower = tok.trim_end_matches('.').to_ascii_lowercase();
        if is_non_author_word(&lower) {
            return (false, false);
        }
        if is_nobiliary_particle(tok) && idx + 1 < raw_tokens.len() {
            has_non_allcaps = true;
            continue;
        }
        if is_capitalized_name_word(tok) {
            has_real_surname_or_given = true;
            has_non_allcaps = true;
            continue;
        }
        if is_allcaps_surname(tok) {
            has_real_surname_or_given = true;
            continue;
        }
        return (false, false);
    }

    (has_real_surname_or_given && has_non_allcaps, has_initial)
}

/// High-precision detector for Page-1 personal author-name rosters
/// (e.g. `Wei Zhang,1,2 Li Chen,1* Kenji Tanaka,2 and David Smith3`,
/// `J. Doe, A. B. Smith, C. Wang`, `Lipeng Wang<sup>1</sup> Shuai Lu<sup>2,3</sup> ...`).
///
/// Designed to strictly reject English article titles, abstracts, prose sentences,
/// institutional affiliations/keywords with descriptive text, and clinical trial lists.
pub fn looks_like_page1_author_roster(text: &str) -> bool {
    let trimmed = text.trim();
    let len = char_len(trimmed);
    if !(5..=2500).contains(&len) {
        return false;
    }
    if re_non_author_prefix().is_match(trimmed) {
        return false;
    }
    if trimmed.contains('@')
        || trimmed.contains('?')
        || trimmed.contains('!')
        || trimmed.contains('。')
        || trimmed.contains('？')
        || trimmed.contains('！')
    {
        return false;
    }
    if re_trial_or_model_code().is_match(trimmed) {
        return false;
    }

    let has_sup_markup = re_sup_tag().is_match(trimmed) || re_latex_sup().is_match(trimmed);
    let has_orcid = re_orcid_marker().is_match(trimmed) || re_orcid_badge().is_match(trimmed);
    let has_unicode_sup = re_unicode_sup().is_match(trimmed);
    let has_author_symbols = trimmed.chars().any(|c| {
        matches!(
            c,
            '*' | '†' | '‡' | '§' | '¶' | '‖' | '#' | '∗' | '✉' | '⊥' | '∥'
        )
    });
    let has_degree_credentials = re_md_phd_author().is_match(trimmed);
    let has_and_connector = re_author_and_sep().is_match(trimmed);
    let has_dot_bullet_sep = trimmed.contains('•') || trimmed.contains('·');

    // Strip ORCID blocks first so `ORCID:` colons and https://orcid.org/ slashes do not trip checks.
    let no_orcid = re_orcid_marker().replace_all(trimmed, " ").into_owned();
    let no_orcid = re_orcid_badge().replace_all(&no_orcid, " ").into_owned();
    if no_orcid.contains(':') || no_orcid.contains('：') {
        return false;
    }

    // Strip superscript markup and replace with a record delimiter so superscript-only
    // Wiley/Nature rosters (`Lipeng Wang<sup>1</sup> Shuai Lu<sup>2,3</sup> ...`) split cleanly.
    let s1 = re_sup_elem().replace_all(&no_orcid, "\x1f").into_owned();
    let s2 = re_latex_sup().replace_all(&s1, "\x1f").into_owned();
    let s3 = re_sup_sub_tags().replace_all(&s2, "").into_owned();
    if s3.contains('%')
        || s3.contains('=')
        || s3.contains('/')
        || s3.contains('[')
        || s3.contains(']')
    {
        return false;
    }

    // Reject prose sentences (multi-letter word followed by period), allowing short
    // name abbreviations like `Jr.`, `Sr.`, `St.`, `Dr.`, `Mr.`, `Ms.`, `Prof.`.
    for cap in re_sentence_period().captures_iter(&s3) {
        let word = cap.get(1).map(|m| m.as_str()).unwrap_or("");
        let lower = word.to_ascii_lowercase();
        if !matches!(
            lower.as_str(),
            "jr" | "sr" | "st" | "dr" | "mr" | "ms" | "mrs" | "prof" | "ph" | "al" | "ch" | "th"
        ) {
            return false;
        }
    }

    // Reject if the text contains institutional keywords (affiliations are handled
    // separately by `looks_like_author_or_affiliation` in FRONTMATTER, never here).
    if re_author_institution().is_match(&s3) {
        return false;
    }

    // Strip degree / generational suffixes (`MD`, `PhD`, `Jr.`, `III`).
    let s4 = re_degree_suffix().replace_all(&s3, " ").into_owned();

    // Replace Unicode superscripts and footnote symbols with record delimiter.
    let s5 = re_unicode_sup().replace_all(&s4, "\x1f").into_owned();
    let has_trailing_affil_digits =
        re_trailing_affil_attached().is_match(&s5) || re_affil_digits().is_match(&s5);
    let s6 = re_trailing_affil_attached()
        .replace_all(&s5, "$1\x1f")
        .into_owned();
    let s7 = re_affil_digits().replace_all(&s6, "\x1f").into_owned();
    let s8: String = s7
        .chars()
        .map(|c| {
            if matches!(
                c,
                '*' | '†'
                    | '‡'
                    | '§'
                    | '¶'
                    | '‖'
                    | '#'
                    | '∗'
                    | '✉'
                    | '⊥'
                    | '∥'
                    | '•'
                    | '·'
                    | ';'
                    | '\n'
            ) {
                '\x1f'
            } else {
                c
            }
        })
        .collect();

    // Reject any leftover digits (e.g. years like `2025`, percentages, measurements).
    if s8.chars().any(|c| c.is_ascii_digit()) {
        return false;
    }

    // Split on `\x1f`, commas, and `and`/`&` connectors.
    let s9 = re_author_and_sep().replace_all(&s8, "\x1f").into_owned();
    let segments: Vec<&str> = s9
        .split(['\x1f', ','])
        .map(str::trim)
        .filter(|seg| !seg.is_empty())
        .collect();
    if segments.is_empty() {
        return false;
    }

    let mut valid_count = 0usize;
    let mut any_initials = false;
    for seg in &segments {
        // Hard reject if ANY non-initial word in ANY segment is a forbidden prose/academic word.
        let seg_tokens: Vec<&str> = seg.split_whitespace().collect();
        for (ti, &tok) in seg_tokens.iter().enumerate() {
            if is_initial_token(tok) {
                continue;
            }
            if tok.chars().count() == 1
                && tok.chars().next().is_some_and(char::is_uppercase)
                && ti > 0
                && ti + 1 < seg_tokens.len()
            {
                continue;
            }
            let clean = tok
                .trim_matches(|c: char| !c.is_alphabetic())
                .to_ascii_lowercase();
            if !clean.is_empty() && is_non_author_word(&clean) {
                return false;
            }
        }
        let (ok, has_init) = is_plausible_person_name(seg);
        if ok {
            valid_count += 1;
            any_initials |= has_init;
        }
    }

    let total = segments.len();
    let has_affil_markers = has_sup_markup
        || has_unicode_sup
        || has_orcid
        || has_author_symbols
        || has_trailing_affil_digits
        || has_degree_credentials;

    if has_affil_markers {
        if valid_count >= 2
            && (valid_count == total || (total >= 4 && valid_count * 10 >= total * 8))
        {
            return true;
        }
        // Single-author paper with explicit strong author markup.
        if total == 1
            && valid_count == 1
            && len <= 60
            && (has_sup_markup || has_orcid || has_degree_credentials)
        {
            return true;
        }
        return false;
    }

    // Markerless rosters (`J. Doe, A. B. Smith, C. Wang` or `Wei Zhang, Li Chen, and David Smith`):
    // require every segment to be a clean personal name.
    if valid_count != total || total < 2 {
        return false;
    }
    valid_count >= 3 || any_initials || has_and_connector || has_dot_bullet_sep
}

/// Demote Page-1 personal author-name roster blocks (above Abstract/Introduction in the
/// frontmatter/title zone) to `frontmatter_noise` so they are preserved verbatim in English
/// instead of being transliterated into target-language names.
pub fn demote_page1_author_rosters(
    blocks: &mut [Block],
    page_sizes: &BTreeMap<u32, (f64, f64)>,
    warnings: &mut Vec<String>,
) {
    let p1_h = page_sizes
        .get(&1)
        .map(|s| s.1)
        .filter(|&h| h > 0.0)
        .unwrap_or(DEFAULT_PAGE.1);

    let title_y0 = blocks
        .iter()
        .filter(|b| b.page == 1 && b.role == "paper_title")
        .map(|b| b.rect.y0)
        .fold(f64::INFINITY, f64::min);

    let abstract_or_body_y0 = blocks
        .iter()
        .filter(|b| {
            if b.page != 1 {
                return false;
            }
            if matches!(b.role.as_str(), "abstract_heading" | "abstract_body") {
                return true;
            }
            let t = b.text.trim();
            if b.role == "section_heading" {
                let lower = t.to_ascii_lowercase();
                if lower.starts_with("1.")
                    || lower.starts_with("1 ")
                    || lower.starts_with("i.")
                    || lower.contains("introduction")
                    || lower.starts_with("abstract")
                    || lower.starts_with("background")
                    || lower.starts_with("summary")
                {
                    return true;
                }
            }
            b.role == "body_paragraph"
                && !b.zone.eq_ignore_ascii_case("FRONTMATTER")
                && char_len(t) >= 180
                && !looks_like_page1_author_roster(t)
        })
        .map(|b| b.rect.y0)
        .fold(f64::INFINITY, f64::min);

    let cutoff_y = if abstract_or_body_y0.is_finite() {
        (abstract_or_body_y0 + 12.0).min(p1_h * 0.60)
    } else {
        p1_h * 0.48
    };

    for block in blocks.iter_mut() {
        if block.page != 1 {
            continue;
        }
        // Only demote roles that OCR commonly misassigns to Page-1 author lines;
        // never touch confirmed `paper_title`, `abstract_*`, captions, footnotes, or table cells.
        if !matches!(
            block.role.as_str(),
            "body_paragraph"
                | "frontmatter_heading"
                | "callout_box"
                | "section_heading"
                | "subsection_heading"
                | "sub_subsection_heading"
                | "unknown"
        ) {
            continue;
        }
        let in_frontmatter_zone = block.zone.eq_ignore_ascii_case("FRONTMATTER")
            || (block.rect.y0 <= cutoff_y && block.rect.y0 <= p1_h * 0.58);
        if !in_frontmatter_zone {
            continue;
        }
        if title_y0.is_finite()
            && block.rect.y1 < title_y0 - 4.0
            && !block.zone.eq_ignore_ascii_case("FRONTMATTER")
        {
            continue;
        }
        if looks_like_page1_author_roster(&block.text) {
            block.role = "frontmatter_noise".to_string();
            warnings.push(format!(
                "block {}: demoted Page-1 personal author roster to frontmatter_noise",
                block.block_id
            ));
        }
    }
}

fn looks_like_author_or_affiliation(text: &str) -> bool {
    if looks_like_page1_author_roster(text) {
        return true;
    }
    let plain = re_sup_sub_tags().replace_all(text, "").trim().to_string();
    if plain.is_empty() {
        return false;
    }
    // Case-sensitive: prose such as "segmentation foundation models" must not
    // be mistaken for an institutional affiliation.
    if re_author_institution().is_match(&plain) {
        return true;
    }
    if plain.contains('@') || plain.contains('✉') {
        return true;
    }
    let sup_count = re_sup_tag().find_iter(text).count();
    if sup_count >= 2 && !re_sentence_sep().is_match(&plain) {
        let names: Vec<&str> = re_author_split()
            .split(&plain)
            .map(|p| p.trim())
            .filter(|p| !p.is_empty())
            .collect();
        if names.len() >= 2 && names.iter().all(|n| char_len(n) <= 60) {
            return true;
        }
        // Wiley / Nature / Cell author lines often separate authors only by
        // affiliation superscripts (`Lipeng Wang<sup>1</sup> Shuai Lu<sup>2,3</sup> ...`)
        // without commas.
        if sup_count >= 3 {
            let sup_parts: Vec<&str> = re_sup_elem()
                .split(text)
                .map(|p| p.trim())
                .filter(|p| !p.is_empty())
                .collect();
            if sup_parts.len() >= 3 && sup_parts.iter().all(|p| char_len(p) <= 45) {
                return true;
            }
        }
    }
    // Clinical journal author lines (`Eun Sun Choi, MD 1 • Boyeon Koo, MD 1,2 • ...`)
    !re_sentence_sep().is_match(&plain)
        && re_md_phd_author().find_iter(&plain).count() >= 2
        && (plain.contains('•') || plain.contains('·') || sup_count >= 2)
}

fn norm_alnum_lower(text: &str) -> String {
    let plain = re_sup_sub_tags().replace_all(text, "");
    plain
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn weighted_median_size(items: &[(f64, i64)]) -> Option<f64> {
    let total: i64 = items.iter().filter(|(_, w)| *w > 0).map(|(_, w)| w).sum();
    if total <= 0 {
        return None;
    }
    let mut sorted: Vec<(f64, i64)> = items.iter().copied().filter(|(_, w)| *w > 0).collect();
    sorted.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut running: i64 = 0;
    for (size, weight) in &sorted {
        running += weight;
        if (running as f64) >= total as f64 / 2.0 {
            return Some(*size);
        }
    }
    sorted.last().map(|(s, _)| *s)
}

// ---- span joining ----

struct SpanEntry {
    x0: f64,
    x1: f64,
    #[allow(dead_code)]
    y0: f64,
    #[allow(dead_code)]
    y1: f64,
    cy: f64,
    size: f64,
    text: String,
    soft: bool,
}

struct LineGroup {
    anchor: f64,
    size: f64,
    main: Vec<f64>,
    items: Vec<SpanEntry>,
}

fn flush_pending(parts: &mut String, kind: &mut Option<&'static str>, pending: &mut String) {
    if let Some(k) = *kind {
        let content = pending.trim();
        if !content.is_empty() {
            parts.push('<');
            parts.push_str(k);
            parts.push('>');
            parts.push_str(content);
            parts.push_str("</");
            parts.push_str(k);
            parts.push('>');
        }
    }
    *kind = None;
    pending.clear();
}

fn join_spans(
    spans: &[Value],
    page_size: Option<(f64, f64)>,
) -> (String, Option<Rect>, Option<f64>) {
    if spans.is_empty() {
        return (String::new(), None, None);
    }
    let mut prepared: Vec<SpanEntry> = Vec::new();
    for span in spans {
        let raw_text = py_str(get(span, "text"));
        let soft_break = raw_text.ends_with('\u{2}');
        let text = sanitize_text(&raw_text);
        if text.trim().is_empty() {
            continue;
        }
        let bbox = match get(span, "bbox") {
            Some(b) if b.is_object() => b.clone(),
            _ => Value::Object(Default::default()),
        };
        let space = get(&bbox, "space")
            .and_then(|v| v.as_str())
            .unwrap_or("pdf_user")
            .to_string();
        let (mut x0, mut y0, mut x1, mut y1) = match (
            to_f64(get(&bbox, "x0")),
            to_f64(get(&bbox, "y0")),
            to_f64(get(&bbox, "x1")),
            to_f64(get(&bbox, "y1")),
        ) {
            (Some(a), Some(b), Some(c), Some(d)) => (a, b, c, d),
            _ => continue,
        };
        if space == "page_normalized" {
            if let Some((w, h)) = page_size {
                x0 *= w;
                x1 *= w;
                y0 *= h;
                y1 *= h;
            }
        }
        let raw_size = to_f64(get(span, "size")).unwrap_or(0.0);
        let size = if raw_size != 0.0 { raw_size } else { y1 - y0 };
        prepared.push(SpanEntry {
            x0,
            x1,
            y0,
            y1,
            cy: (y0 + y1) / 2.0,
            size,
            text,
            soft: soft_break,
        });
    }
    if prepared.is_empty() {
        return (String::new(), None, None);
    }

    prepared.sort_by(|a, b| a.cy.partial_cmp(&b.cy).unwrap_or(std::cmp::Ordering::Equal));
    let mut line_groups: Vec<LineGroup> = Vec::new();
    for entry0 in prepared {
        let (entry_cy, entry_size) = (entry0.cy, entry0.size);
        let mut entry = Some(entry0);
        let mut placed = false;
        let start = line_groups.len().saturating_sub(3);
        for gi in (start..line_groups.len()).rev() {
            let (tol, anchor) = {
                let g = &line_groups[gi];
                (1.5f64.max(0.55 * entry_size.max(g.size)), g.anchor)
            };
            if (entry_cy - anchor).abs() <= tol {
                let g = &mut line_groups[gi];
                g.items.push(entry.take().unwrap());
                g.size = g.size.max(entry_size);
                if entry_size >= 0.7 * g.size {
                    g.main.push(entry_cy);
                    g.anchor = g.main.iter().sum::<f64>() / g.main.len() as f64;
                }
                placed = true;
                break;
            }
        }
        if !placed {
            line_groups.push(LineGroup {
                anchor: entry_cy,
                size: entry_size,
                main: if entry_size > 0.0 {
                    vec![entry_cy]
                } else {
                    Vec::new()
                },
                items: vec![entry.take().unwrap()],
            });
        }
    }

    let mut lines: Vec<String> = Vec::new();
    let mut soft_flags: Vec<bool> = Vec::new();
    for group in &mut line_groups {
        group
            .items
            .sort_by(|a, b| a.x0.partial_cmp(&b.x0).unwrap_or(std::cmp::Ordering::Equal));
        let mut parts = String::new();
        let mut prev_x1: Option<f64> = None;
        // Use character-weighted median size so a leading drop-cap (e.g. 28pt 'S'
        // in Radiology/Nature/JAMA) never inflates `em` and turns the entire first
        // line of normal 9pt prose into `<sup>...</sup>`.
        let line_size_weights: Vec<(f64, i64)> = group
            .items
            .iter()
            .filter(|e| e.size > 0.0)
            .map(|e| (e.size, char_len(e.text.trim()).max(1) as i64))
            .collect();
        let em = weighted_median_size(&line_size_weights)
            .unwrap_or(group.size)
            .max(1.0);
        let main_cys: Vec<f64> = group
            .items
            .iter()
            .filter(|e| e.size >= 0.75 * em && e.size <= 1.35 * em)
            .map(|e| e.cy)
            .collect();
        let main_cy = if main_cys.is_empty() {
            group.anchor
        } else {
            main_cys.iter().sum::<f64>() / main_cys.len() as f64
        };
        let mut pending_kind: Option<&'static str> = None;
        let mut pending_text = String::new();
        for entry in &group.items {
            let text = &entry.text;
            let mut small_kind: Option<&'static str> = None;
            if em >= 4.0 && entry.size <= 0.8 * em && char_len(text.trim()) <= 24 {
                if entry.cy <= main_cy - 0.08 * em {
                    small_kind = Some("sup");
                } else if entry.cy >= main_cy + 0.10 * em {
                    small_kind = Some("sub");
                }
            }
            if let Some(kind) = small_kind {
                if pending_kind.is_some() && pending_kind != Some(kind) {
                    flush_pending(&mut parts, &mut pending_kind, &mut pending_text);
                }
                if pending_kind.is_some() {
                    if let Some(px1) = prev_x1 {
                        if entry.x0 - px1 > (0.35 * em).max(1.5) {
                            flush_pending(&mut parts, &mut pending_kind, &mut pending_text);
                        }
                    }
                }
                if pending_kind.is_none() {
                    pending_kind = Some(kind);
                }
                pending_text.push_str(text.trim());
                prev_x1 = Some(prev_x1.map(|p| p.max(entry.x1)).unwrap_or(entry.x1));
                continue;
            }
            flush_pending(&mut parts, &mut pending_kind, &mut pending_text);
            if let Some(px1) = prev_x1 {
                let gap = entry.x0 - px1;
                if gap > (0.12 * em).max(0.35) && !parts.ends_with(' ') && !text.starts_with(' ') {
                    parts.push(' ');
                }
            }
            parts.push_str(text);
            prev_x1 = Some(prev_x1.map(|p| p.max(entry.x1)).unwrap_or(entry.x1));
        }
        flush_pending(&mut parts, &mut pending_kind, &mut pending_text);
        let cleaned = re_word_spaces().replace_all(&parts, " ").trim().to_string();
        if !cleaned.is_empty() {
            soft_flags.push(group.items.iter().any(|e| e.soft));
            lines.push(cleaned);
        }
    }

    let mut joined = String::new();
    let mut prev_soft = false;
    for (idx, line) in lines.iter().enumerate() {
        if joined.is_empty() {
            joined = line.clone();
        } else if prev_soft {
            joined.push_str(line);
        } else if joined.ends_with('-')
            && line
                .chars()
                .next()
                .map(|c| c.is_lowercase() || c.is_ascii_digit())
                .unwrap_or(false)
        {
            joined.pop();
            joined.push_str(line);
        } else {
            joined.push(' ');
            joined.push_str(line);
        }
        prev_soft = soft_flags[idx];
    }

    // prepared was consumed into line_groups; union over group items.
    let rects: Vec<Rect> = line_groups
        .iter()
        .flat_map(|g| g.items.iter().map(|e| Rect::new(e.x0, e.y0, e.x1, e.y1)))
        .collect();
    let union = if rects.is_empty() {
        None
    } else {
        Some(Rect::from_union(&rects))
    };
    // ponytail: weight items rebuilt from groups (same entries, same result).
    let weight_items: Vec<(f64, i64)> = line_groups
        .iter()
        .flat_map(|g| g.items.iter())
        .filter(|e| e.size > 0.0)
        .map(|e| (e.size, char_len(e.text.trim()).max(1) as i64))
        .collect();
    let median_size = weighted_median_size(&weight_items);
    (joined, union, median_size)
}

const MATH_SYMBOLS: &str = "=+-−×÷±≤≥≠≈∑∏∫√∞∂∇^_{}[]()<>|/\\";

fn looks_like_formula(text: &str) -> bool {
    let stripped = text.trim();
    if stripped.is_empty() || char_len(stripped) > 240 {
        return false;
    }
    let len = char_len(stripped);
    let letters = stripped
        .chars()
        .filter(|c| c.is_alphabetic() && (*c as u32) < 0x4E00)
        .count() as i64;
    let math_count = stripped
        .chars()
        .filter(|c| MATH_SYMBOLS.contains(*c) || c.is_ascii_digit())
        .count() as i64;
    let has_op = ["=", "^", "_", "∫", "√", "∑"]
        .iter()
        .any(|op| stripped.contains(op));
    math_count >= 3 && letters <= (8).max((len as f64 * 0.35) as i64) && has_op
}

// ---- file reading ----

fn read_json_loose(path: &Path, warnings: &mut Vec<String>) -> Value {
    match std::fs::read_to_string(path) {
        Ok(s) => match serde_json::from_str(&s) {
            Ok(v) => v,
            Err(e) => {
                warnings.push(format!("ignoring invalid JSON in {}: {e}", path.display()));
                Value::Object(Default::default())
            }
        },
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                warnings.push(format!("ignoring unreadable {}: {e}", path.display()));
            }
            Value::Object(Default::default())
        }
    }
}

fn read_json_strict(path: &Path) -> Result<Value, String> {
    let s = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&s).map_err(|e| format!("{}: {e}", path.display()))
}

fn provider_page_dims(rows: &[Value]) -> BTreeMap<u32, (f64, f64)> {
    let mut dims = BTreeMap::new();
    for row in rows {
        let page = to_int(get(row, "page"));
        let w = to_f64(get(row, "page_width"));
        let h = to_f64(get(row, "page_height"));
        if let (Some(p), Some(w), Some(h)) = (page, w, h) {
            if p > 0 && w > 0.0 && h > 0.0 {
                dims.entry(p as u32).or_insert((w, h));
            }
        }
    }
    dims
}

/// Page sizes from the PDF's own MediaBox dictionaries (std-only).
/// Python used the pdfium backend; this handles the common uncompressed
/// Page-object / inherited-Pages cases and otherwise falls back to {}.
fn pdf_page_sizes(pdf_path: Option<&Path>) -> BTreeMap<u32, (f64, f64)> {
    let mut sizes = BTreeMap::new();
    let Some(path) = pdf_path else { return sizes };
    let Ok(bytes) = std::fs::read(path) else {
        return sizes;
    };
    let text = String::from_utf8_lossy(&bytes);

    fn mediaboxes(s: &str) -> Vec<(f64, f64)> {
        // Find "[a b c d]" following /MediaBox.
        let mut out = Vec::new();
        let mut rest = s;
        while let Some(idx) = rest.find("/MediaBox") {
            let after = &rest[idx + "/MediaBox".len()..];
            if let Some(open) = after.find('[') {
                if after[..open]
                    .trim()
                    .chars()
                    .all(|c| !c.is_alphabetic() || c == '/')
                    || open <= 4
                {
                    if let Some(close_rel) = after[open..].find(']') {
                        let inner = &after[open + 1..open + close_rel];
                        let nums: Vec<f64> = inner
                            .split_whitespace()
                            .filter_map(|t| t.parse().ok())
                            .collect();
                        if nums.len() >= 4 {
                            let w = nums[2] - nums[0];
                            let h = nums[3] - nums[1];
                            if w > 0.0 && h > 0.0 {
                                out.push((w, h));
                            }
                        }
                        rest = &after[open + close_rel + 1..];
                        continue;
                    }
                }
            }
            rest = after;
        }
        out
    }

    // Split into indirect objects; pick /Type/Page objects in order.
    let mut page_boxes: Vec<Option<(f64, f64)>> = Vec::new();
    let mut pages_box: Option<(f64, f64)> = None;
    let mut rest = text.as_ref();
    while let Some(idx) = rest.find("obj") {
        let after = &rest[idx + 3..];
        let end = after.find("endobj").unwrap_or(after.len());
        let obj = &after[..end];
        let compact: String = obj.chars().filter(|c| !c.is_whitespace()).collect();
        let boxes = mediaboxes(obj);
        if compact.contains("/Type/Pages") || compact.contains("/Type\\u002fPages") {
            if pages_box.is_none() {
                if let Some(b) = boxes.first() {
                    pages_box = Some(*b);
                }
            }
        } else if compact.contains("/Type/Page") {
            page_boxes.push(boxes.first().copied());
        }
        rest = &after[end..];
    }
    if !page_boxes.is_empty() {
        for (i, b) in page_boxes.iter().enumerate() {
            let size = b.or(pages_box);
            if let Some((w, h)) = size {
                sizes.insert((i + 1) as u32, (w, h));
            }
        }
        if !sizes.is_empty() {
            return sizes;
        }
    }
    // Fallback: every MediaBox in order (inherited boxes may repeat).
    let all = mediaboxes(&text);
    if let Some(first) = all.first() {
        // Only trust a single unambiguous box.
        if all.iter().all(|b| *b == *first) {
            sizes.insert(1, *first);
        }
    }
    sizes
}

fn bbox_to_rect(
    bbox: &Value,
    page_pt: (f64, f64),
    provider_dims: Option<(f64, f64)>,
) -> Option<Rect> {
    let x0 = to_f64(get(bbox, "x0"))?;
    let y0 = to_f64(get(bbox, "y0"))?;
    let x1 = to_f64(get(bbox, "x1"))?;
    let y1 = to_f64(get(bbox, "y1"))?;
    let rect = match get(bbox, "space")
        .and_then(|v| v.as_str())
        .unwrap_or("provider")
    {
        "page_normalized" => {
            let (w, h) = page_pt;
            Rect::new(x0 * w, y0 * h, x1 * w, y1 * h)
        }
        "pdf_user" => Rect::new(x0, y0, x1, y1),
        _ => {
            let (w_pt, h_pt) = page_pt;
            let (sx, sy) = match provider_dims {
                Some((pw, ph)) if pw > 0.0 && ph > 0.0 => (w_pt / pw, h_pt / ph),
                _ => (1.0, 1.0),
            };
            Rect::new(x0 * sx, y0 * sy, x1 * sx, y1 * sy)
        }
    };
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return None;
    }
    Some(rect)
}

fn median_span_size(row: Option<&Value>) -> Option<f64> {
    let row = row?;
    let spans = get(row, "span_metadata")?.as_array()?;
    let sizes: Vec<f64> = spans
        .iter()
        .filter_map(|s| to_f64(get(s, "size")))
        .filter(|s| *s > 0.0)
        .collect();
    median(sizes)
}

/// Parse a potentially page-qualified block id (`"p3:12"` -> `(Some(3), "12")`,
/// `"12"` -> `(None, "12")`). Preserves the page qualifier instead of dropping
/// it, preventing cross-page collisions when OCR assigns page-local ids `"1".."N"`.
fn parse_qualified_block_id(value: Option<&Value>) -> (Option<u32>, String) {
    let text = py_str(value);
    if let Some((prefix, tail)) = text.rsplit_once(':') {
        let p_trim = prefix.trim();
        if let Some(rest) = p_trim
            .strip_prefix('p')
            .or_else(|| p_trim.strip_prefix('P'))
        {
            if let Ok(pg) = rest.parse::<u32>() {
                if pg > 0 && !tail.is_empty() {
                    return (Some(pg), tail.to_string());
                }
            }
        }
        return (None, tail.to_string());
    }
    (None, text)
}

fn qualify_block_id(page: u32, raw_id: &str, force_qualify: bool) -> String {
    if !force_qualify || page == 0 {
        return raw_id.to_string();
    }
    let prefix = format!("p{page}:");
    if raw_id.starts_with(&prefix) {
        raw_id.to_string()
    } else {
        format!("{prefix}{raw_id}")
    }
}

fn lookup_page_map<'a, T>(
    map: &'a HashMap<(u32, String), T>,
    page: u32,
    raw_id: &str,
) -> Option<&'a T> {
    map.get(&(page, raw_id.to_string()))
        .or_else(|| map.get(&(0, raw_id.to_string())))
}

fn contains_page_set(set: &BTreeSet<(u32, String)>, page: u32, raw_id: &str) -> bool {
    set.contains(&(page, raw_id.to_string())) || set.contains(&(0, raw_id.to_string()))
}

fn caption_label(kind: &str, item: &Value) -> String {
    let number_key = if kind == "figure" {
        "figure_number"
    } else {
        "table_number"
    };
    let mut number = get(item, number_key);
    if number.is_none() {
        number = get(item, "number");
    }
    if let Some(n) = number {
        if !n.is_null() && !py_str(Some(n)).trim().is_empty() {
            return format!(
                "{} {}",
                if kind == "figure" { "Figure" } else { "Table" },
                py_str(Some(n))
            );
        }
    }
    let caption = or_chain(&[get(item, "caption_text"), get(item, "caption")])
        .map(|v| py_str(Some(v)))
        .unwrap_or_default();
    if let Some(cap) = re_caption_label().captures(&caption) {
        return cap[1].to_string();
    }
    String::new()
}

type PageBlockKey = (u32, String);
type FloatAssetEntry = (PageBlockKey, (String, i64, String));
type StructureMeta = (HashMap<PageBlockKey, i64>, HashMap<PageBlockKey, String>);

struct FloatMeta {
    assets: Vec<FloatAssetEntry>, // insertion order, setdefault
    caption_owners: HashMap<PageBlockKey, String>,
    inner_ids: BTreeSet<PageBlockKey>,
    caption_labels: HashMap<PageBlockKey, String>,
}

fn float_metadata(root: &Path, resolved: &Value, warnings: &mut Vec<String>) -> FloatMeta {
    let mut meta = FloatMeta {
        assets: Vec::new(),
        caption_owners: HashMap::new(),
        inner_ids: BTreeSet::new(),
        caption_labels: HashMap::new(),
    };
    fn add_item(meta: &mut FloatMeta, kind: &str, item: &Value) {
        if !item.is_object() {
            return;
        }
        let ident = py_str(or_chain(&[
            get(item, "figure_id"),
            get(item, "table_id"),
            get(item, "id"),
        ]));
        let page = int_or(
            if truthy(get(item, "page")) {
                get(item, "page")
            } else {
                None
            },
            0,
        );
        let item_page = page.max(0) as u32;
        let label_raw = or_chain(&[get(item, "caption_text"), get(item, "caption")])
            .map(|v| py_str(Some(v)))
            .unwrap_or_default();
        let label = take_chars(&label_raw, 80);
        let clabel = caption_label(kind, item);
        let assets: Vec<Value> = get(item, "asset_block_ids")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let mut captions: Vec<Value> = get(item, "caption_block_ids")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        if let Some(legend) = get(item, "legend_block_id") {
            if truthy(Some(legend)) && !captions.contains(legend) {
                captions.push(legend.clone());
            }
        }
        for bid in &assets {
            let (pg_opt, bare) = parse_qualified_block_id(Some(bid));
            let key = (pg_opt.unwrap_or(item_page), bare);
            if !meta.assets.iter().any(|(k, _)| *k == key) {
                meta.assets
                    .push((key, (kind.to_string(), page, label.clone())));
            }
        }
        for bid in &captions {
            let (pg_opt, bare) = parse_qualified_block_id(Some(bid));
            let key = (pg_opt.unwrap_or(item_page), bare);
            if !ident.is_empty() {
                meta.caption_owners
                    .entry(key.clone())
                    .or_insert_with(|| ident.clone());
            }
            if !clabel.is_empty() {
                meta.caption_labels
                    .entry(key)
                    .or_insert_with(|| clabel.clone());
            }
        }
        if let Some(inner) = get(item, "inner_text_block_ids").and_then(|v| v.as_array()) {
            for bid in inner {
                let (pg_opt, bare) = parse_qualified_block_id(Some(bid));
                if !bare.is_empty() {
                    meta.inner_ids.insert((pg_opt.unwrap_or(item_page), bare));
                }
            }
        }
    }
    if let Some(figs) = get(resolved, "figures").and_then(|v| v.as_array()) {
        for item in figs.clone() {
            add_item(&mut meta, "figure", &item);
        }
    }
    if let Some(tbls) = get(resolved, "tables").and_then(|v| v.as_array()) {
        for item in tbls.clone() {
            add_item(&mut meta, "table", &item);
        }
    }
    let fig_inv = read_json_loose(
        &root.join("derived").join("figure_inventory.json"),
        warnings,
    );
    if let Some(items) = get(&fig_inv, "matched_figures").and_then(|v| v.as_array()) {
        for item in items.clone() {
            add_item(&mut meta, "figure", &item);
        }
    }
    let tbl_inv = read_json_loose(&root.join("derived").join("table_inventory.json"), warnings);
    if let Some(items) = get(&tbl_inv, "tables").and_then(|v| v.as_array()) {
        for item in items.clone() {
            add_item(&mut meta, "table", &item);
        }
    }
    meta
}

fn structure_metadata(root: &Path, warnings: &mut Vec<String>) -> StructureMeta {
    let data = read_json_loose(&root.join("exports").join("structure-tree.json"), warnings);
    let mut levels: HashMap<(u32, String), i64> = HashMap::new();
    let mut contexts: HashMap<(u32, String), String> = HashMap::new();

    fn walk(
        nodes: Option<&Value>,
        parent_path: &[String],
        levels: &mut HashMap<(u32, String), i64>,
        contexts: &mut HashMap<(u32, String), String>,
    ) {
        let Some(nodes) = nodes.and_then(|v| v.as_array()) else {
            return;
        };
        for node in nodes {
            if !node.is_object() {
                continue;
            }
            let title = py_str(get(node, "title")).trim().to_string();
            let node_page = to_int(get(node, "page")).unwrap_or(0).max(0) as u32;
            let (h_pg, h_bare) = parse_qualified_block_id(get(node, "block_id"));
            let heading_key = (h_pg.unwrap_or(node_page), h_bare);
            let mut current_path: Vec<String> = parent_path.to_vec();
            if !title.is_empty() {
                current_path.push(title);
            }
            if !heading_key.1.is_empty() {
                if let Some(level) = to_int(get(node, "level")) {
                    if level > 0 {
                        levels.entry(heading_key.clone()).or_insert(level);
                    }
                }
                contexts
                    .entry(heading_key.clone())
                    .or_insert_with(|| parent_path.join(" > "));
            }
            let children = get(node, "children");
            let mut child_ids: BTreeSet<(u32, String)> = BTreeSet::new();
            if let Some(kids) = children.and_then(|v| v.as_array()) {
                for child in kids {
                    if child.is_object() {
                        let c_page = to_int(get(child, "page")).unwrap_or(0).max(0) as u32;
                        if let Some(bids) =
                            get(child, "subtree_block_ids").and_then(|v| v.as_array())
                        {
                            for bid in bids {
                                let (pg_opt, bare) = parse_qualified_block_id(Some(bid));
                                child_ids.insert((pg_opt.unwrap_or(c_page), bare));
                            }
                        }
                    }
                }
            }
            if let Some(bids) = get(node, "subtree_block_ids").and_then(|v| v.as_array()) {
                for bid in bids {
                    let (pg_opt, bare) = parse_qualified_block_id(Some(bid));
                    let key = (pg_opt.unwrap_or(node_page), bare);
                    if key.1.is_empty() || key == heading_key || child_ids.contains(&key) {
                        continue;
                    }
                    if !current_path.is_empty() {
                        contexts
                            .entry(key)
                            .or_insert_with(|| current_path.join(" > "));
                    }
                }
            }
            if let Some(bids) = get(node, "own_block_ids").and_then(|v| v.as_array()) {
                for bid in bids {
                    let (pg_opt, bare) = parse_qualified_block_id(Some(bid));
                    let key = (pg_opt.unwrap_or(node_page), bare);
                    if !key.1.is_empty() && key != heading_key && !current_path.is_empty() {
                        contexts
                            .entry(key)
                            .or_insert_with(|| current_path.join(" > "));
                    }
                }
            }
            walk(children, &current_path, levels, contexts);
        }
    }

    walk(get(&data, "nodes"), &[], &mut levels, &mut contexts);
    (levels, contexts)
}

fn manifest_doc_id(root: &Path, warnings: &mut Vec<String>) -> Option<String> {
    let data = read_json_loose(&root.join("bundle.manifest.json"), warnings);
    match get(&data, "doc_id") {
        Some(v) if truthy(Some(v)) => Some(py_str(Some(v))),
        _ => None,
    }
}

pub fn load_bundle(bundle_dir: &Path, pdf_path: Option<&Path>) -> Result<LoadedBundle, String> {
    let root = bundle_dir;
    if !root.is_dir() {
        return Err(format!("Bundle directory not found: {}", root.display()));
    }
    let mut warnings: Vec<String> = Vec::new();

    let resolved_path = root.join("derived").join("resolved_document.json");
    let structured_path = root.join("derived").join("blocks.structured.jsonl");
    let evidence_path = root.join("evidence").join("document_evidence.json");

    let mut resolved = Value::Object(Default::default());
    if resolved_path.is_file() {
        resolved = read_json_strict(&resolved_path)?;
        if !resolved.is_object() {
            resolved = Value::Object(Default::default());
        }
    } else {
        warnings.push(format!(
            "missing {}; falling back to blocks.structured.jsonl",
            resolved_path.display()
        ));
    }

    let mut structured_rows: Vec<Value> = Vec::new();
    if structured_path.is_file() {
        let content = std::fs::read_to_string(&structured_path)
            .map_err(|e| format!("{}: {e}", structured_path.display()))?;
        for line in content.lines() {
            let line = line.trim();
            if !line.is_empty() {
                let v: Value = serde_json::from_str(line)
                    .map_err(|e| format!("{}: {e}", structured_path.display()))?;
                structured_rows.push(v);
            }
        }
    }
    let mut structured_by_page_id: HashMap<(u32, String), Value> = HashMap::new();
    let mut structured_by_id_fallback: HashMap<String, Value> = HashMap::new();
    for row in &structured_rows {
        if let Some(bid) = get(row, "block_id") {
            let (pg_opt, bare) = parse_qualified_block_id(Some(bid));
            let row_page = pg_opt
                .or_else(|| to_int(get(row, "page")).map(|p| p.max(0) as u32))
                .or_else(|| to_int(get(row, "page_no")).map(|p| p.max(0) as u32))
                .unwrap_or(0);
            if !bare.is_empty() {
                structured_by_page_id
                    .entry((row_page, bare.clone()))
                    .or_insert_with(|| row.clone());
                structured_by_id_fallback
                    .entry(bare)
                    .or_insert_with(|| row.clone());
            }
        }
    }

    let mut evidence = Value::Object(Default::default());
    if evidence_path.is_file() {
        evidence = read_json_strict(&evidence_path)?;
        if !evidence.is_object() {
            evidence = Value::Object(Default::default());
        }
    }
    let mut evidence_pages: BTreeMap<u32, Value> = BTreeMap::new();
    if let Some(pages) = get(&evidence, "pages").and_then(|v| v.as_array()) {
        for ev_page in pages {
            if let Some(p) = to_int(get(ev_page, "page")) {
                if p > 0 {
                    evidence_pages.insert(p as u32, ev_page.clone());
                }
            }
        }
    }

    let mut page_sizes: BTreeMap<u32, (f64, f64)> = BTreeMap::new();
    for (page_no, ev_page) in &evidence_pages {
        let w = f64_or(
            if truthy(get(ev_page, "page_width_pt")) {
                get(ev_page, "page_width_pt")
            } else {
                None
            },
            0.0,
        );
        let h = f64_or(
            if truthy(get(ev_page, "page_height_pt")) {
                get(ev_page, "page_height_pt")
            } else {
                None
            },
            0.0,
        );
        if w > 0.0 && h > 0.0 {
            page_sizes.insert(*page_no, (w, h));
        }
    }
    for (page_no, size) in pdf_page_sizes(pdf_path) {
        page_sizes.entry(page_no).or_insert(size);
    }

    let provider_dims = provider_page_dims(&structured_rows);

    let mut raw_blocks: Vec<Value> = get(&resolved, "blocks")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if raw_blocks.is_empty() {
        for row in &structured_rows {
            if truthy(get(row, "block_id")) {
                let mut m = serde_json::Map::new();
                m.insert(
                    "block_id".into(),
                    get(row, "block_id").cloned().unwrap_or(Value::Null),
                );
                m.insert(
                    "page".into(),
                    get(row, "page").cloned().unwrap_or(Value::Null),
                );
                let role = get(row, "role")
                    .cloned()
                    .unwrap_or_else(|| Value::String("unknown".into()));
                m.insert("role".into(), role);
                m.insert(
                    "text".into(),
                    get(row, "text")
                        .cloned()
                        .unwrap_or_else(|| Value::String(String::new())),
                );
                m.insert(
                    "bbox".into(),
                    get(row, "bbox").cloned().unwrap_or(Value::Null),
                );
                let ro = or_chain(&[get(row, "reading_order"), get(row, "raw_order")])
                    .cloned()
                    .unwrap_or_else(|| Value::from(0));
                m.insert("reading_order".into(), ro);
                raw_blocks.push(Value::Object(m));
            }
        }
    }

    let doc_id = {
        let from_resolved = get(&resolved, "doc_id").filter(|v| truthy(Some(*v)));
        if let Some(v) = from_resolved {
            py_str(Some(v))
        } else if let Some(v) = manifest_doc_id(root, &mut warnings) {
            v
        } else {
            root.file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        }
    };
    let meta = float_metadata(root, &resolved, &mut warnings);
    let (structure_levels, section_contexts) = structure_metadata(root, &mut warnings);

    // Ensure page sizes for every referenced page.
    let mut max_page: i64 = 0;
    for b in &raw_blocks {
        max_page = max_page.max(if truthy(get(b, "page")) {
            to_int(get(b, "page")).unwrap_or(0)
        } else {
            0
        });
    }
    if let Some(figs) = get(&resolved, "figures").and_then(|v| v.as_array()) {
        for f in figs {
            max_page = max_page.max(if truthy(get(f, "page")) {
                to_int(get(f, "page")).unwrap_or(0)
            } else {
                0
            });
        }
    }
    if let Some(m) = page_sizes.keys().max() {
        max_page = max_page.max(*m as i64);
    }
    for page_no in 1..=max_page {
        page_sizes.entry(page_no as u32).or_insert(DEFAULT_PAGE);
    }

    // Detect whether raw_blocks reuse bare page-local block_ids across multiple pages
    // (e.g. "1", "2", "4" repeated on every page). When true, qualify every emitted
    // Block.block_id as "p{page}:{raw_id}" so layout/units/typeset/compose never collide.
    let mut seen_pages_by_bare: HashMap<String, u32> = HashMap::new();
    let mut has_page_local_id_collisions = false;
    for raw in &raw_blocks {
        let raw_bid = py_str(if truthy(get(raw, "block_id")) {
            get(raw, "block_id")
        } else {
            None
        });
        if raw_bid.is_empty() {
            continue;
        }
        let pg = to_int(get(raw, "page")).unwrap_or(1).max(0) as u32;
        if let Some(&prev_pg) = seen_pages_by_bare.get(&raw_bid) {
            if prev_pg != pg {
                has_page_local_id_collisions = true;
                break;
            }
        } else {
            seen_pages_by_bare.insert(raw_bid, pg);
        }
    }

    let mut blocks: Vec<Block> = Vec::new();
    let mut block_evidence_texts: HashMap<String, String> = HashMap::new();
    let mut block_provider_texts: HashMap<String, String> = HashMap::new();
    for raw in &raw_blocks {
        let raw_block_id = py_str(if truthy(get(raw, "block_id")) {
            get(raw, "block_id")
        } else {
            None
        });
        if raw_block_id.is_empty() {
            continue;
        }
        let (parsed_pg, bare_id) =
            parse_qualified_block_id(Some(&Value::String(raw_block_id.clone())));
        let raw_page = parsed_pg.or_else(|| {
            get(raw, "page")
                .filter(|v| truthy(Some(*v)))
                .and_then(|v| to_int(Some(v)))
                .map(|i| i.max(0) as u32)
        });
        let row = raw_page
            .and_then(|pg| structured_by_page_id.get(&(pg, bare_id.clone())))
            .or_else(|| {
                if has_page_local_id_collisions {
                    None
                } else {
                    structured_by_id_fallback.get(&bare_id)
                }
            });
        let page_val = or_chain(&[get(raw, "page"), row.and_then(|r| get(r, "page"))]);
        let page_opt = match page_val {
            Some(v) if truthy(Some(v)) => to_int(Some(v)),
            _ => Some(1),
        };
        let Some(page_i) = page_opt else { continue };
        let page = parsed_pg.unwrap_or_else(|| page_i.max(0) as u32);
        let block_id = qualify_block_id(page, &bare_id, has_page_local_id_collisions);
        let page_pt = page_sizes.get(&page).copied().unwrap_or(DEFAULT_PAGE);

        // bbox: resolved dict, else structured row (list in provider space
        // per the Python comment; dict honoured too).
        let mut rect: Option<Rect> = None;
        match get(raw, "bbox") {
            Some(b) if b.is_object() => {
                rect = bbox_to_rect(b, page_pt, provider_dims.get(&page).copied());
            }
            _ => {
                if let Some(r) = row {
                    match get(r, "bbox") {
                        Some(Value::Array(a)) if a.len() >= 4 => {
                            let mut m = serde_json::Map::new();
                            m.insert("space".into(), Value::String("provider".into()));
                            for (i, k) in ["x0", "y0", "x1", "y1"].iter().enumerate() {
                                m.insert((*k).into(), a[i].clone());
                            }
                            rect = bbox_to_rect(
                                &Value::Object(m),
                                page_pt,
                                provider_dims.get(&page).copied(),
                            );
                        }
                        Some(b) if b.is_object() => {
                            rect = bbox_to_rect(b, page_pt, provider_dims.get(&page).copied());
                        }
                        _ => {}
                    }
                }
            }
        }
        let Some(mut rect) = rect else { continue };

        let mut role = py_str(or_chain(&[
            get(raw, "role"),
            row.and_then(|r| get(r, "role")),
        ]));
        if role.is_empty() {
            role = "unknown".to_string();
        }
        let provider_text = sanitize_text(&py_str(or_chain(&[
            get(raw, "text"),
            row.and_then(|r| get(r, "text")),
        ])))
        .trim()
        .to_string();

        let empty_obj = Value::Object(Default::default());
        let ev_page = evidence_pages.get(&page).unwrap_or(&empty_obj);
        let spans: Vec<Value> = get(ev_page, "spans_by_block")
            .and_then(|m| m.as_object())
            .and_then(|m| {
                m.get(&raw_block_id)
                    .or_else(|| m.get(&bare_id))
                    .or_else(|| m.get(&block_id))
            })
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let (evidence_text, evidence_rect, evidence_size) = join_spans(&spans, Some(page_pt));

        let mut text = provider_text.clone();
        let mut has_evidence = false;
        if !evidence_text.is_empty() {
            has_evidence = true;
            if let Some(er) = evidence_rect {
                if er.width() > 0.0 && er.height() > 0.0 {
                    rect = er;
                }
            }
            if provider_text.is_empty() {
                text = evidence_text.clone();
            } else {
                let ev_plain = re_sup_sub_tags()
                    .replace_all(&evidence_text, "")
                    .into_owned();
                let ratio = char_len(&ev_plain) as f64 / (char_len(&provider_text).max(1) as f64);
                let provider_has_latex =
                    provider_text.contains('$') || provider_text.contains('\\');
                let min_ratio = if provider_has_latex { 0.45 } else { 0.75 };
                let lower = evidence_text.to_lowercase();
                if min_ratio <= ratio
                    && ratio <= 1.35
                    && (provider_has_latex || !(lower.contains("<sup>") || lower.contains("<sub>")))
                {
                    text = provider_text.clone();
                } else {
                    text = evidence_text.clone();
                    if !(0.75..=1.35).contains(&ratio) {
                        warnings.push(format!(
                            "block {block_id}: text reconciled from L2 evidence spans (provider={} chars, evidence={} chars)",
                            char_len(&provider_text),
                            char_len(&ev_plain)
                        ));
                    }
                }
            }
        } else if role_in(&role, TRANSLATE_ROLES) && text.is_empty() {
            warnings.push(format!("block {block_id}: translated role has no text"));
        }

        let font_size = if evidence_size.map(|s| s != 0.0).unwrap_or(false) {
            evidence_size.unwrap()
        } else if let Some(s) = median_span_size(row) {
            if s != 0.0 {
                s
            } else {
                10.0
            }
        } else {
            10.0
        };

        let mut heading_level_v: Option<Value> = get(raw, "heading_level")
            .filter(|value| !value.is_null())
            .cloned();
        if heading_level_v.is_none() {
            if let Some(r) = row {
                heading_level_v = get(r, "heading_level")
                    .filter(|value| !value.is_null())
                    .cloned();
            }
        }
        if heading_level_v.is_none() {
            if let Some(l) = lookup_page_map(&structure_levels, page, &bare_id) {
                heading_level_v = Some(Value::from(*l));
            }
        }
        let heading_level = heading_level_v
            .as_ref()
            .and_then(|v| to_int(Some(v)))
            .map(|i| i.max(0) as u32);

        let zone = py_str(or_chain(&[
            get(raw, "zone"),
            row.and_then(|r| get(r, "zone")),
        ]));
        let mut reading_order_v: Option<Value> = get(raw, "reading_order").cloned();
        if reading_order_v.is_none() {
            if let Some(r) = row {
                reading_order_v =
                    or_chain(&[get(r, "reading_order"), get(r, "raw_order")]).cloned();
            }
        }
        let reading_order = match reading_order_v.as_ref() {
            Some(v) if truthy(Some(v)) => to_int(Some(v)).unwrap_or(0),
            _ => 0,
        };

        let span_lines = spans
            .iter()
            .filter(|s| !py_str(get(s, "text")).trim().is_empty())
            .count();

        // Recovery promotions (elif chain in Python).
        let footnote_promote = role == "unknown"
            && char_len(text.trim()) <= 1200
            && re_footnote_unknown().is_match(&text)
            && !(page == 1
                && blocks.iter().any(|o: &Block| {
                    o.role == "frontmatter_noise"
                        && (o.font_size - font_size).abs() <= 0.5
                        && (o.rect.y0 - rect.y0).abs() <= 18.0
                }));
        if footnote_promote {
            role = "footnote".to_string();
            warnings.push(format!(
                "block {block_id}: promoted unknown role to footnote from marker/size"
            ));
        } else if role_in(&role, FLOAT_ROLES)
            && matches!(role.as_str(), "formula" | "equation" | "display_equation")
            && re_bullet().is_match(&text)
            && re_word3().is_match(&text)
        {
            role = "body_paragraph".to_string();
            warnings.push(format!(
                "block {block_id}: promoted bullet-list formula to body_paragraph"
            ));
        } else if role == "unknown" && looks_like_formula(&text) {
            role = "formula".to_string();
            warnings.push(format!(
                "block {block_id}: promoted unknown role to formula from L2 evidence"
            ));
        } else if role == "unknown"
            && char_len(text.trim()) >= 120
            && span_lines >= 2
            && !text.to_lowercase().contains("doi.org")
            && !text.to_lowercase().contains("http://")
            && !text.to_lowercase().contains("https://")
            && !looks_like_author_or_affiliation(&text)
        {
            let height_ratio = rect.center_y() / page_pt.1.max(1.0);
            if (0.04..=0.94).contains(&height_ratio) {
                role = "body_paragraph".to_string();
                warnings.push(format!(
                    "block {block_id}: promoted unknown role to body_paragraph from L2 evidence ({} chars, {span_lines} spans)",
                    char_len(&text)
                ));
            }
        }

        if contains_page_set(&meta.inner_ids, page, &bare_id)
            && !role_in(&role, FLOAT_ROLES)
            && !matches!(role.as_str(), "figure_caption" | "table_caption")
        {
            role = "figure_inner_text".to_string();
            warnings.push(format!(
                "block {block_id}: protected as figure_inner_text by OCR metadata"
            ));
        }

        let owner_id = {
            let s = py_str(or_chain(&[
                get(raw, "owner_id"),
                row.and_then(|r| get(r, "owner_id")),
            ]));
            if s.is_empty() {
                lookup_page_map(&meta.caption_owners, page, &bare_id)
                    .cloned()
                    .unwrap_or_default()
            } else {
                s
            }
        };
        let caption_label = lookup_page_map(&meta.caption_labels, page, &bare_id)
            .cloned()
            .unwrap_or_default();
        let section_context = lookup_page_map(&section_contexts, page, &bare_id)
            .cloned()
            .unwrap_or_default();

        block_evidence_texts.insert(block_id.clone(), evidence_text.clone());
        block_provider_texts.insert(block_id.clone(), provider_text.clone());
        blocks.push(Block {
            block_id,
            page,
            role,
            text,
            rect,
            reading_order,
            heading_level,
            font_size,
            zone,
            has_evidence_spans: has_evidence,
            owner_id,
            caption_label,
            section_context,
        });
    }

    // Reconcile cross-column / cross-block OCR merges where the OCR engine
    // folded a continuation block B's text onto the end of preceding block A's
    // provider_text and left B with empty provider_text (`role="unknown"`).
    // Without splitting, either B stays untranslated English in the PDF AND is
    // duplicated under A, or (when B >= 120 chars) B is promoted and translated
    // twice. Splitting A back to its own L2 evidence text and promoting B to
    // `body_paragraph` lets `units.rs` merge A+B cleanly into one unit spanning
    // both frames.
    if blocks.len() >= 2 {
        let mut order_idx: Vec<usize> = (0..blocks.len()).collect();
        order_idx.sort_by(|&ai, &bi| {
            let a = &blocks[ai];
            let b = &blocks[bi];
            a.reading_order
                .cmp(&b.reading_order)
                .then_with(|| a.page.cmp(&b.page))
                .then_with(|| {
                    a.rect
                        .y0
                        .partial_cmp(&b.rect.y0)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| {
                    a.rect
                        .x0
                        .partial_cmp(&b.rect.x0)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        });
        for pair in order_idx.windows(2) {
            let prev_idx = pair[0];
            let next_idx = pair[1];
            let (same_page, prev_is_body, next_is_candidate) = {
                let prev = &blocks[prev_idx];
                let next = &blocks[next_idx];
                let next_empty_prov = block_provider_texts
                    .get(&next.block_id)
                    .map(|s| s.is_empty())
                    .unwrap_or(false);
                (
                    prev.page == next.page,
                    prev.role == "body_paragraph" && prev.has_evidence_spans,
                    next_empty_prov
                        && next.has_evidence_spans
                        && matches!(next.role.as_str(), "unknown" | "body_paragraph"),
                )
            };
            if !(same_page && prev_is_body && next_is_candidate) {
                continue;
            }
            let prev_id = blocks[prev_idx].block_id.clone();
            let next_id = blocks[next_idx].block_id.clone();
            let prev_prov = block_provider_texts
                .get(&prev_id)
                .cloned()
                .unwrap_or_default();
            let prev_ev = block_evidence_texts
                .get(&prev_id)
                .cloned()
                .unwrap_or_default();
            let next_ev = block_evidence_texts
                .get(&next_id)
                .cloned()
                .unwrap_or_default();
            if prev_prov.is_empty() || prev_ev.is_empty() || next_ev.is_empty() {
                continue;
            }
            let prev_prov_norm = norm_alnum_lower(&prev_prov);
            let prev_ev_norm = norm_alnum_lower(&prev_ev);
            let next_ev_norm = norm_alnum_lower(&next_ev);
            if next_ev_norm.len() < 8 || prev_prov_norm.len() <= prev_ev_norm.len() {
                continue;
            }
            let tail_probe: String = next_ev_norm
                .chars()
                .rev()
                .take(32)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            let head_probe: String = next_ev_norm.chars().take(24).collect();
            let prev_already_absorbed_next = prev_prov_norm.ends_with(&tail_probe)
                || (head_probe.len() >= 12
                    && prev_prov_norm.contains(&head_probe)
                    && !prev_ev_norm.contains(&head_probe));
            if prev_already_absorbed_next {
                blocks[prev_idx].text = prev_ev;
                let was_unknown = blocks[next_idx].role == "unknown";
                if was_unknown {
                    blocks[next_idx].role = "body_paragraph".to_string();
                }
                warnings.push(format!(
                    "block {prev_id}: split OCR-merged continuation into {next_id} from L2 evidence{}",
                    if was_unknown {
                        " (promoted unknown continuation to body_paragraph)"
                    } else {
                        " (deduplicated)"
                    }
                ));
            }
        }
    }

    let body_sizes: Vec<f64> = blocks
        .iter()
        .filter(|b| role_in(&b.role, BODY_ROLES) && b.font_size > 0.0)
        .map(|b| b.font_size)
        .collect();
    let body_median = median(body_sizes).unwrap_or(10.0);
    for block in &mut blocks {
        let trimmed = block.text.trim();
        let stripped_len = char_len(trimmed);
        let line_count = trimmed.lines().count();
        if block.page <= 2
            && block.role == "frontmatter_noise"
            && (5..=300).contains(&stripped_len)
            && line_count <= 4
            && !block.text.contains('@')
            && !block.text.to_lowercase().contains("http")
            && !looks_like_page1_author_roster(&block.text)
            && block.font_size >= 12.0f64.max(1.35 * body_median)
            && (block.page == 1 || stripped_len >= 20)
        {
            if trimmed.contains('\n') {
                block.text = trimmed
                    .lines()
                    .map(|l| l.trim())
                    .filter(|l| !l.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
            }
            block.role = "paper_title".to_string();
            warnings.push(format!(
                "block {}: promoted frontmatter_noise to paper_title (font {:.1}pt vs body {:.1}pt)",
                block.block_id, block.font_size, body_median
            ));
        }
        let cur_trimmed = block.text.trim();
        // Protect frontmatter author lines that OCR already tagged as body_paragraph
        // (e.g. Radiology `Eun Sun Choi, MD • Boyeon Koo, MD ...`).
        if block.page == 1
            && block.role == "body_paragraph"
            && block.zone.eq_ignore_ascii_case("FRONTMATTER")
            && looks_like_author_or_affiliation(&block.text)
        {
            block.role = "frontmatter_noise".to_string();
            warnings.push(format!(
                "block {}: demoted frontmatter author line to frontmatter_noise",
                block.block_id
            ));
        }
        // Protect short publisher web-badge / UI chrome strings that OCR sometimes
        // promotes to headings or body_paragraph on pages 1-2 (e.g. MDPI `check for updates`,
        // RSC `View Article Online` / `View Journal | View Issue` / `PAPER`).
        let badge_lower = cur_trimmed
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_ascii_lowercase();
        if block.page <= 2
            && !matches!(
                block.role.as_str(),
                "paper_title" | "frontmatter_noise" | "watermark"
            )
            && matches!(
                badge_lower.as_str(),
                "check for updates"
                    | "view article online"
                    | "view journal | view issue"
                    | "view journal"
                    | "view issue"
                    | "crossmark"
                    | "open access"
                    | "paper"
                    | "article"
                    | "communication"
                    | "review"
            )
        {
            block.role = "frontmatter_noise".to_string();
            warnings.push(format!(
                "block {}: demoted publisher badge/chrome {:?} to frontmatter_noise",
                block.block_id, cur_trimmed
            ));
        }
        // Protect short journal masthead / volume lines (e.g. `Orthopedic Reviews\nVol. 17, 2025`)
        // that OCR occasionally tags as body_paragraph on page 1.
        if block.page == 1
            && block.role == "body_paragraph"
            && stripped_len <= 64
            && !cur_trimmed.ends_with('.')
            && (cur_trimmed.contains("Vol.")
                || cur_trimmed.contains("Volume ")
                || cur_trimmed.contains("Issue ")
                || cur_trimmed.starts_with('©'))
        {
            block.role = "frontmatter_noise".to_string();
            warnings.push(format!(
                "block {}: demoted masthead/volume line to frontmatter_noise",
                block.block_id
            ));
        }
    }

    // Coalesce fragmented same-line title words on Page 1 (e.g. `paperforge-ocr-rs --provider native_pdf`
    // emitting one block per word where only 1-2 words received `frontmatter_heading` and the rest
    // stayed `unknown`, leaving residual English title fragments unerased).
    {
        let has_complete_p1_title = blocks
            .iter()
            .any(|b| b.page == 1 && b.role == "paper_title" && char_len(b.text.trim()) >= 30);
        if !has_complete_p1_title {
            let p1_seed_idxs: Vec<usize> = blocks
                .iter()
                .enumerate()
                .filter(|(_, b)| {
                    b.page == 1
                        && matches!(b.role.as_str(), "frontmatter_heading" | "paper_title")
                        && !b.text.trim().is_empty()
                        && b.rect.y0
                            < page_sizes.get(&1).map(|s| s.1).unwrap_or(DEFAULT_PAGE.1) * 0.45
                })
                .map(|(i, _)| i)
                .collect();
            if !p1_seed_idxs.is_empty() {
                let seed_y0 = p1_seed_idxs
                    .iter()
                    .map(|&i| blocks[i].rect.y0)
                    .fold(f64::INFINITY, f64::min);
                let seed_y1 = p1_seed_idxs
                    .iter()
                    .map(|&i| blocks[i].rect.y1)
                    .fold(f64::NEG_INFINITY, f64::max);
                let seed_x0 = p1_seed_idxs
                    .iter()
                    .map(|&i| blocks[i].rect.x0)
                    .fold(f64::INFINITY, f64::min);
                let seed_h = p1_seed_idxs
                    .iter()
                    .map(|&i| blocks[i].rect.height())
                    .fold(0.0f64, f64::max)
                    .max(10.0);
                // Collect `unknown` word fragments sitting inside the same vertical title band
                // (or on the same lines as the seeds) with title-like height and x0 near/right of title start.
                let mut title_idxs: Vec<usize> = p1_seed_idxs.clone();
                for (i, b) in blocks.iter().enumerate() {
                    if b.page != 1 || b.role != "unknown" || b.text.trim().is_empty() {
                        continue;
                    }
                    let txt = b.text.trim();
                    if char_len(txt) > 40
                        || txt.contains('@')
                        || txt.to_ascii_lowercase().contains("cite this")
                    {
                        continue;
                    }
                    let in_band = b.rect.y0 >= seed_y0 - 4.0
                        && b.rect.y1 <= seed_y1 + 4.0
                        && b.rect.height() >= (seed_h * 0.65).max(9.5)
                        && b.rect.x0 >= seed_x0 - 60.0;
                    if in_band && !title_idxs.contains(&i) {
                        title_idxs.push(i);
                    }
                }
                if title_idxs.len() >= 3 {
                    // Sort line-by-line (quantized y0) then left-to-right x0.
                    let line_tol = (seed_h * 0.55).max(6.0);
                    title_idxs.sort_by(|&a, &b| {
                        let ya = blocks[a].rect.y0;
                        let yb = blocks[b].rect.y0;
                        if (ya - yb).abs() <= line_tol {
                            blocks[a]
                                .rect
                                .x0
                                .partial_cmp(&blocks[b].rect.x0)
                                .unwrap_or(std::cmp::Ordering::Equal)
                        } else {
                            ya.partial_cmp(&yb).unwrap_or(std::cmp::Ordering::Equal)
                        }
                    });
                    let union_rect = Rect::from_union(
                        &title_idxs
                            .iter()
                            .map(|&i| blocks[i].rect)
                            .collect::<Vec<_>>(),
                    );
                    let joined_text = title_idxs
                        .iter()
                        .map(|&i| blocks[i].text.trim())
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" ");
                    let min_ro = title_idxs
                        .iter()
                        .map(|&i| blocks[i].reading_order)
                        .min()
                        .unwrap_or(0);
                    let max_fs = title_idxs
                        .iter()
                        .map(|&i| blocks[i].font_size.max(blocks[i].rect.height()))
                        .fold(14.0f64, f64::max);
                    let keep_idx = title_idxs[0];
                    blocks[keep_idx].role = "paper_title".to_string();
                    blocks[keep_idx].text = joined_text;
                    blocks[keep_idx].rect = union_rect;
                    blocks[keep_idx].reading_order = min_ro;
                    blocks[keep_idx].font_size = max_fs;
                    let drop_set: BTreeSet<usize> = title_idxs[1..].iter().copied().collect();
                    warnings.push(format!(
                        "block {}: coalesced {} fragmented page-1 title blocks into paper_title",
                        blocks[keep_idx].block_id,
                        title_idxs.len()
                    ));
                    let mut keep_pos = 0usize;
                    blocks.retain(|_| {
                        let keep = !drop_set.contains(&keep_pos);
                        keep_pos += 1;
                        keep
                    });
                }
            }
        }
    }

    // Promote Page-1 footnote email/affiliation continuation lines that OCR tagged
    // `frontmatter_noise` / `unknown` while overlapping or sitting directly beneath a
    // `footnote` block in the same column (prevents un-erased email residues like
    // `dapingwang1963@qq.com` bleeding beneath translated footnotes).
    {
        let p1_footnotes: Vec<(Rect, f64)> = blocks
            .iter()
            .filter(|b| b.page == 1 && b.role == "footnote")
            .map(|b| (b.rect, b.font_size))
            .collect();
        if !p1_footnotes.is_empty() {
            for block in &mut blocks {
                if block.page != 1
                    || !matches!(block.role.as_str(), "frontmatter_noise" | "unknown")
                    || block.text.trim().is_empty()
                {
                    continue;
                }
                let lower = block.text.to_ascii_lowercase();
                let looks_like_fn_cont = lower.contains('@')
                    || lower.contains("e-mail")
                    || lower.contains("email")
                    || lower.contains("china")
                    || lower.contains("university")
                    || lower.contains("hospital")
                    || lower.contains("laboratory");
                if !looks_like_fn_cont {
                    continue;
                }
                let near_footnote = p1_footnotes.iter().any(|(fr, ffs)| {
                    let min_w = fr.width().min(block.rect.width()).max(1.0);
                    let h_ov = fr.horizontal_overlap(&block.rect) >= 0.60 * min_w;
                    let v_near = block.rect.y0 >= fr.y0 - 2.0
                        && block.rect.y0 <= fr.y1 + 8.0
                        && (block.font_size <= (*ffs).max(body_median) + 1.0);
                    h_ov && v_near
                });
                if near_footnote {
                    block.role = "footnote".to_string();
                    warnings.push(format!(
                        "block {}: promoted footnote email/affiliation continuation to footnote",
                        block.block_id
                    ));
                }
            }
        }
    }

    // Structured-abstract role normalization (page 1–2):
    // 1) Promote misclassified `callout_box` / `body_paragraph` continuations directly
    //    following an `abstract_body` in the same horizontal band (e.g. RSNA `Conclusion: ...`).
    // 2) Protect copyright notices inside an abstract callout box (`©RSNA, 2026`).
    // 3) Promote `section_heading` subheads directly preceding `abstract_body` blocks
    //    (e.g. Orthopedic Reviews `Background` / `Objective` / `Methods` / `Results` / `Conclusion`)
    //    to `abstract_heading` so the entire structured abstract flows in one unified container.
    let abstract_lead_re = regex::Regex::new(
        r"(?i)^\s*(?:background|purpose|objective|objectives|aim|aims|methods|materials\s+and\s+methods|patients\s+and\s+methods|results|findings|conclusion|conclusions|discussion|interpretation|summary|significance|clinical\s+relevance|limitations)\s*[:：\-—]",
    )
    .unwrap();
    let abstract_subhead_re = regex::Regex::new(
        r"(?i)^\s*(?:abstract|background|purpose|objective|objectives|aim|aims|methods|materials\s+and\s+methods|patients\s+and\s+methods|results|findings|conclusion|conclusions|discussion|interpretation|summary|significance)\s*[:：]?\s*$",
    )
    .unwrap();
    let abs_rects: Vec<(u32, Rect)> = blocks
        .iter()
        .filter(|b| b.role == "abstract_body")
        .map(|b| (b.page, b.rect))
        .collect();
    if !abs_rects.is_empty() {
        for block in &mut blocks {
            if block.page > 2 {
                continue;
            }
            let same_page_abs: Vec<Rect> = abs_rects
                .iter()
                .filter(|(p, _)| *p == block.page)
                .map(|(_, r)| *r)
                .collect();
            if same_page_abs.is_empty() {
                continue;
            }
            let abs_min_x0 = same_page_abs
                .iter()
                .map(|r| r.x0)
                .fold(f64::INFINITY, f64::min);
            let abs_max_x1 = same_page_abs
                .iter()
                .map(|r| r.x1)
                .fold(f64::NEG_INFINITY, f64::max);
            let abs_max_y1 = same_page_abs
                .iter()
                .map(|r| r.y1)
                .fold(f64::NEG_INFINITY, f64::max);
            let t = block.text.trim();
            if matches!(block.role.as_str(), "callout_box" | "body_paragraph")
                && (block.rect.x0 - abs_min_x0).abs() <= 28.0
                && block.rect.y0 >= abs_max_y1 - 4.0
                && block.rect.y0 <= abs_max_y1 + 60.0
            {
                if t.starts_with('©') || t.to_ascii_lowercase().starts_with("copyright") {
                    block.role = "frontmatter_noise".to_string();
                } else if abstract_lead_re.is_match(t) && block.rect.x1 <= abs_max_x1 + 28.0 {
                    block.role = "abstract_body".to_string();
                }
            } else if block.role == "section_heading"
                && abstract_subhead_re.is_match(t)
                && (block.rect.x0 - abs_min_x0).abs() <= 24.0
                && same_page_abs
                    .iter()
                    .any(|ar| ar.y0 >= block.rect.y1 - 4.0 && ar.y0 - block.rect.y1 <= 28.0)
            {
                block.role = "abstract_heading".to_string();
            }
        }
    }

    // KB-level pure-Rust Layout Understanding pass (`BlockRoleModel`, ~4.2 KB weights,
    // < 0.05 ms/page): calibrates ambiguous or misclassified frontmatter / callout /
    // abstract roles across unseen publishers when model confidence >= 0.88.
    let mut page_order: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (idx, b) in blocks.iter().enumerate() {
        if !b.text.trim().is_empty() {
            page_order.entry(b.page).or_default().push(idx);
        }
    }
    let mut role_updates: Vec<(usize, String, String)> = Vec::new();
    for (pno, mut idxs) in page_order {
        idxs.sort_by(|&a, &b| {
            blocks[a]
                .rect
                .y0
                .partial_cmp(&blocks[b].rect.y0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(
                    blocks[a]
                        .rect
                        .x0
                        .partial_cmp(&blocks[b].rect.x0)
                        .unwrap_or(std::cmp::Ordering::Equal),
                )
        });
        let (pw, ph) = page_sizes.get(&pno).copied().unwrap_or((595.276, 790.866));
        for (pos, &idx) in idxs.iter().enumerate() {
            let b = &blocks[idx];
            if b.page > 2 {
                continue;
            }
            let eligible = matches!(
                b.role.as_str(),
                "callout_box" | "unknown" | "frontmatter_noise"
            ) || (b.page == 1
                && matches!(b.role.as_str(), "body_paragraph" | "section_heading")
                && b.rect.y0 < ph * 0.65);
            if !eligible {
                continue;
            }
            let prev_rect = pos.checked_sub(1).map(|p| blocks[idxs[p]].rect);
            let next_rect = idxs.get(pos + 1).map(|&n| blocks[n].rect);
            let feats = crate::layout_model::extract_block_features(
                b,
                prev_rect,
                next_rect,
                pw,
                ph,
                body_median,
            );
            let (pred, conf) = crate::layout_model::predict_block_role(&feats);
            if conf < 0.88 {
                continue;
            }
            let new_role = match pred {
                crate::layout_model::LayoutRoleClass::ProtectChrome
                    if matches!(b.role.as_str(), "callout_box" | "body_paragraph")
                        && b.text.trim().chars().count() <= 140 =>
                {
                    Some("frontmatter_noise")
                }
                crate::layout_model::LayoutRoleClass::PaperTitle
                    if b.role == "frontmatter_noise"
                        && b.font_size >= 1.25 * body_median
                        && b.text.trim().chars().count() <= 300
                        && !looks_like_page1_author_roster(&b.text) =>
                {
                    Some("paper_title")
                }
                crate::layout_model::LayoutRoleClass::AbstractHeading
                    if matches!(b.role.as_str(), "section_heading" | "callout_box") =>
                {
                    Some("abstract_heading")
                }
                crate::layout_model::LayoutRoleClass::AbstractBody
                    if matches!(b.role.as_str(), "callout_box" | "unknown") =>
                {
                    Some("abstract_body")
                }
                _ => None,
            };
            if let Some(nr) = new_role {
                if nr != b.role {
                    role_updates.push((
                        idx,
                        nr.to_string(),
                        format!(
                            "block {}: layout_model calibrated {} -> {} (conf={:.2})",
                            b.block_id, b.role, nr, conf
                        ),
                    ));
                }
            }
        }
    }
    for (idx, nr, warn) in role_updates {
        blocks[idx].role = nr;
        warnings.push(warn);
    }

    // High-precision Page-1 personal author-name roster guard: demote English author
    // rosters above Abstract/Introduction to `frontmatter_noise` regardless of OCR zone.
    demote_page1_author_rosters(&mut blocks, &page_sizes, &mut warnings);

    // Safe In-Place Table Cell Extraction:
    // For every `table_asset` block with L2 native PDF spans in `document_evidence.json`,
    // group spans into visual rows & cells, keep ALL numeric/statistical/abbreviation cells
    // 100% untouched in the original vector PDF, and emit ONLY natural-language headers &
    // row labels as tightly bounded `table_cell` blocks.
    let mut table_cell_blocks: Vec<Block> = Vec::new();
    let trailing_stat_re =
        regex::Regex::new(r"\s+(?:[<>≤≥]?\d+(?:\.\d+)?(?:\s*\([^)]*\))?(?:\s*[†‡*])?)\s*$")
            .unwrap();
    let multi_stat_col_re =
        regex::Regex::new(r"(?:^|\s)[<>≤≥]?\d+(?:\.\d+)?(?:\s*\([^)]+\)|\s*%)").unwrap();
    let dna_primer_re = regex::Regex::new(r"\b[ACGT]{10,}\b").unwrap();
    let stacked_subrow_re = regex::Regex::new(r"\)[A-Za-z]").unwrap();
    for tb in &blocks {
        if tb.role != "table_asset" {
            continue;
        }
        let Some(ev_page) = evidence_pages.get(&tb.page) else {
            continue;
        };
        let (_, bare_id) = parse_qualified_block_id(Some(&Value::String(tb.block_id.clone())));
        let spans_opt = get(ev_page, "spans_by_block")
            .and_then(|m| get(m, &bare_id).or_else(|| get(m, &tb.block_id)))
            .and_then(|v| v.as_array());
        let Some(raw_spans) = spans_opt else {
            continue;
        };
        if raw_spans.is_empty() {
            continue;
        }
        #[derive(Clone)]
        struct RawCellSpan {
            x0: f64,
            y0: f64,
            x1: f64,
            y1: f64,
            fs: f64,
            bold: bool,
            text: String,
        }
        let mut parsed: Vec<RawCellSpan> = Vec::new();
        for sp in raw_spans {
            let txt = sanitize_text(&py_str(get(sp, "text")));
            if txt.trim().is_empty() {
                continue;
            }
            let Some(bb) = get(sp, "bbox") else {
                continue;
            };
            let x0 = f64_or(get(bb, "x0"), 0.0);
            let y0 = f64_or(get(bb, "y0"), 0.0);
            let x1 = f64_or(get(bb, "x1"), 0.0);
            let y1 = f64_or(get(bb, "y1"), 0.0);
            if x1 <= x0 || y1 <= y0 {
                continue;
            }
            let fs = f64_or(get(sp, "size"), 8.5).clamp(5.0, 18.0);
            let bold = get(sp, "is_bold")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            parsed.push(RawCellSpan {
                x0,
                y0,
                x1,
                y1,
                fs,
                bold,
                text: txt,
            });
        }
        if parsed.is_empty() {
            continue;
        }
        let is_numeric_stat_span = |s: &str| -> bool {
            let t = s.trim();
            let first = t.chars().next().unwrap_or(' ');
            if first.is_ascii_digit() || first == '…' || t == "NA" || t == "N/A" {
                return true;
            }
            if (first == '.' || first == '<' || first == '>')
                && t.chars().nth(1).is_some_and(|c| c.is_ascii_digit())
            {
                return true;
            }
            false
        };

        // Detect leftmost numeric/statistical column boundary so we can:
        // (1) split L2 spans where PyMuPDF glued a trailing numeric value onto a
        //     long row label (e.g. `Peritumoral arterial hyperenhancement 1.64 (0.83, 3.22)`),
        // (2) prevent solo group headers (`Clinical features`, `MRI features`) from
        //     extending their erase rect across untouched numeric columns.
        let mut numeric_x0s: Vec<f64> = parsed
            .iter()
            .filter(|s| is_numeric_stat_span(&s.text))
            .map(|s| s.x0)
            .collect();
        numeric_x0s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let first_numeric_col_x0: Option<f64> = if numeric_x0s.len() >= 3 {
            // Take the 10th percentile of numeric span x0 values (robust against 1-2 stray outliers)
            let idx = ((numeric_x0s.len() as f64) * 0.10).floor() as usize;
            Some(numeric_x0s[idx.min(numeric_x0s.len() - 1)])
        } else {
            None
        };
        if let Some(num_x0) = first_numeric_col_x0 {
            for sp in &mut parsed {
                if sp.x0 < num_x0 - 20.0 && sp.x1 > num_x0 + 8.0 {
                    if let Some(m) = trailing_stat_re.find(&sp.text) {
                        let prefix = sp.text[..m.start()].trim_end();
                        if prefix.chars().filter(|c| c.is_ascii_alphabetic()).count() >= 4 {
                            sp.text = prefix.to_string();
                            sp.x1 = (num_x0 - 3.0).max(sp.x0 + 10.0);
                        }
                    }
                }
            }
        }

        // Snapshot every raw span rect across the entire table BEFORE row clustering
        // so emitted table_cell rects NEVER expand horizontally over any neighboring
        // column span (even multi-line stacked spans clustered into an adjacent row!).
        let all_table_span_rects: Vec<(f64, f64, f64, f64)> =
            parsed.iter().map(|s| (s.x0, s.y0, s.x1, s.y1)).collect();
        let table_w = tb.rect.width().max(1.0);

        // Sort top-to-bottom then left-to-right
        parsed.sort_by(|a, b| {
            a.y0.partial_cmp(&b.y0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.x0.partial_cmp(&b.x0).unwrap_or(std::cmp::Ordering::Equal))
        });
        // Cluster into visual rows
        let mut rows: Vec<Vec<RawCellSpan>> = Vec::new();
        for sp in parsed {
            let cy = 0.5 * (sp.y0 + sp.y1);
            let same_row = rows.last().is_some_and(|last_row| {
                let row_cy: f64 = last_row.iter().map(|s| 0.5 * (s.y0 + s.y1)).sum::<f64>()
                    / (last_row.len() as f64);
                let row_fs = last_row[0].fs;
                (cy - row_cy).abs() <= (row_fs * 0.50).max(4.0)
            });
            if same_row {
                rows.last_mut().unwrap().push(sp);
            } else {
                rows.push(vec![sp]);
            }
        }

        let trailing_cmp_op = |s: &str| -> bool {
            s.trim_end()
                .chars()
                .last()
                .is_some_and(|c| matches!(c, '<' | '>' | '≤' | '≥' | '=' | '±'))
        };

        let is_translatable_cell = |text: &str, cell_w: f64, cell_h: f64, cell_fs: f64| -> bool {
            let t = text.trim();
            if t.len() < 3 {
                return false;
            }
            // Reject PyMuPDF-glued stacked multi-row cells (`No (n = 1131)Yes (n = 273)`):
            // flattening two vertical sub-rows onto one horizontal line breaks row-to-stat alignment.
            if cell_h > cell_fs * 1.60 && stacked_subrow_re.is_match(t) {
                return false;
            }
            // Reject multi-column glued rows (e.g. `Apnoea–hypopnoea index 7 (2–22) 7 (2–21) ...`,
            // `Aggrecan GCTACGGAGACAAGGATGAGTTC L38480`, or `Median (P25–P75) Median (P25–P75) ...`).
            if multi_stat_col_re.find_iter(t).count() >= 2 || dna_primer_re.is_match(t) {
                return false;
            }
            if cell_w > table_w * 0.42
                && (t.matches("Median").count() >= 2
                    || t.matches("Mean").count() >= 2
                    || t.matches("P25").count() >= 2)
            {
                return false;
            }
            // Reject unbalanced-paren fragments split across a superscript (`Sequence (5` / `) GeneBank...`).
            let opens = t.chars().filter(|&c| c == '(').count();
            let closes = t.chars().filter(|&c| c == ')').count();
            if opens != closes && cell_w > table_w * 0.28 {
                return false;
            }
            // Reject pure numeric/stat/range/p-value cells or pure placeholders
            let non_space: Vec<char> = t.chars().filter(|c| !c.is_whitespace()).collect();
            if non_space.is_empty() {
                return false;
            }
            let digits = non_space.iter().filter(|c| c.is_ascii_digit()).count();
            let letters = non_space.iter().filter(|c| c.is_ascii_alphabetic()).count();
            if letters == 0 || (digits > 0 && (digits as f64) / (non_space.len() as f64) > 0.35) {
                return false;
            }
            // Must contain at least one real natural-language English word (>= 3 chars with a
            // lowercase letter, excluding common unit/lab/stat tokens).
            const SKIP_WORDS: &[&str] = &[
                "na", "n/a", "ns", "hr", "or", "ci", "sd", "iqr", "log", "cm", "mm", "ml", "iu",
                "mg", "kg", "vs", "ref", "min", "max", "ast", "alt", "ggt", "afp", "albi", "mri",
                "ct", "hbp", "aphe", "meris", "peris", "pivka", "bmi", "sais", "hcc",
            ];
            let has_real_word = t.split(|c: char| !c.is_ascii_alphabetic()).any(|w| {
                w.len() >= 3
                    && w.chars().any(|c| c.is_ascii_lowercase())
                    && !SKIP_WORDS.contains(&w.to_ascii_lowercase().as_str())
            });
            has_real_word
        };

        let mut cell_seq = 0usize;
        for (row_idx, row) in rows.iter_mut().enumerate() {
            row.sort_by(|a, b| a.x0.partial_cmp(&b.x0).unwrap_or(std::cmp::Ordering::Equal));
            // Merge horizontally adjacent spans within the same cell (never merge
            // a text label into an adjacent numeric/statistical column, EXCEPT when
            // `prev` ends with a comparison operator like `without ODI ≥` followed
            // immediately by its threshold value `15/h`!).
            let mut cells: Vec<RawCellSpan> = Vec::new();
            for sp in row.drain(..) {
                let merge = cells.last().is_some_and(|prev| {
                    let gap = sp.x0 - prev.x1;
                    let is_threshold_cont = trailing_cmp_op(&prev.text)
                        && sp.text.trim().chars().count() <= 14
                        && gap >= -2.0
                        && gap <= (prev.fs * 0.95).max(6.0);
                    is_threshold_cont
                        || (gap >= -2.0
                            && gap <= (prev.fs * 0.65).max(4.5)
                            && !is_numeric_stat_span(&sp.text)
                            && !is_numeric_stat_span(&prev.text))
                });
                if merge {
                    let prev = cells.last_mut().unwrap();
                    let need_sp = !prev.text.ends_with(' ')
                        && !sp.text.starts_with(' ')
                        && (sp.x0 - prev.x1) > 1.2;
                    if need_sp {
                        prev.text.push(' ');
                    }
                    prev.text.push_str(&sp.text);
                    prev.x0 = prev.x0.min(sp.x0);
                    prev.y0 = prev.y0.min(sp.y0);
                    prev.x1 = prev.x1.max(sp.x1);
                    prev.y1 = prev.y1.max(sp.y1);
                    prev.bold = prev.bold || sp.bold;
                    prev.fs = prev.fs.max(sp.fs);
                } else {
                    cells.push(sp);
                }
            }
            let row_only_one_cell = cells.len() == 1;
            for ci in 0..cells.len() {
                let cell = &cells[ci];
                let clean_txt = cell.text.split_whitespace().collect::<Vec<_>>().join(" ");
                let cell_w = (cell.x1 - cell.x0).max(0.0);
                let cell_h = (cell.y1 - cell.y0).max(0.0);
                if !is_translatable_cell(&clean_txt, cell_w, cell_h, cell.fs) {
                    continue;
                }
                let mut max_x1 = if ci + 1 < cells.len() {
                    (cells[ci + 1].x0 - 6.0).max(cell.x1 + 2.0)
                } else if row_idx > 1 && first_numeric_col_x0.is_some_and(|nx| cell.x0 < nx - 20.0)
                {
                    // Solo group subheader (`Clinical features`, `MRI features`) or
                    // first-column label: stay inside the first column instead of
                    // spanning across numeric columns.
                    let nx = first_numeric_col_x0.unwrap();
                    (nx - 6.0).max(cell.x1 + 2.0)
                } else {
                    (cell.x1 + 48.0).min(tb.rect.x1 - 2.0).max(cell.x1 + 4.0)
                };
                // Never allow a first-column row label to expand into the numeric
                // column (e.g. after stripping a PyMuPDF-glued trailing stat span).
                if row_idx > 1 {
                    if let Some(nx) = first_numeric_col_x0 {
                        if cell.x0 < nx - 20.0 {
                            max_x1 = max_x1.min((nx - 3.0).max(cell.x1));
                        }
                    }
                }
                // Hard neighbor guard across ALL spans in the table (including multi-line
                // stacked spans clustered on neighboring rows): NEVER let `max_x1` graze
                // ANY span to the right in `[cell.y0 - 2.5, cell.y1 + 2.5]`!
                if let Some(nearest_right_x0) = all_table_span_rects
                    .iter()
                    .filter(|&&(sx0, sy0, _sx1, sy1)| {
                        sx0 > cell.x1 - 1.5 && sy1 > cell.y0 - 2.5 && sy0 < cell.y1 + 2.5
                    })
                    .map(|&(sx0, _, _, _)| sx0)
                    .reduce(f64::min)
                {
                    max_x1 = max_x1.min((nearest_right_x0 - 3.0).max(cell.x1));
                }
                // Header rows (top 2 rows), bold spans, or short solo group subheaders
                // (`Clinical features`, `MRI features`) render crisply emphasized.
                // Wide multi-column body rows are NEVER promoted to bold header.
                let is_header =
                    row_idx <= 1 || cell.bold || (row_only_one_cell && cell_w <= table_w * 0.40);
                cell_seq += 1;
                table_cell_blocks.push(Block {
                    block_id: format!("{}_c{cell_seq}", tb.block_id),
                    page: tb.page,
                    role: "table_cell".to_string(),
                    text: clean_txt,
                    rect: Rect::new(cell.x0, cell.y0, max_x1, cell.y1),
                    reading_order: tb.reading_order,
                    heading_level: None,
                    font_size: cell.fs,
                    zone: if is_header {
                        "TABLE_HEADER".to_string()
                    } else {
                        "TABLE_CELL".to_string()
                    },
                    has_evidence_spans: true,
                    owner_id: tb.block_id.clone(),
                    caption_label: String::new(),
                    section_context: tb.section_context.clone(),
                });
            }
        }
    }
    if !table_cell_blocks.is_empty() {
        warnings.push(format!(
            "expanded {} translatable table_cell blocks from L2 spans",
            table_cell_blocks.len()
        ));
        blocks.extend(table_cell_blocks);
    }

    // On a page with a recognized title, long body-like blocks above the
    // title are metadata/legal notices, not paper prose.
    let mut title_by_page: HashMap<u32, usize> = HashMap::new();
    for (i, b) in blocks.iter().enumerate() {
        if b.role == "paper_title" {
            title_by_page.insert(b.page, i);
        }
    }
    for i in 0..blocks.len() {
        let Some(&ti) = title_by_page.get(&blocks[i].page) else {
            continue;
        };
        if ti == i {
            continue;
        }
        let (ty0, demote) = {
            let b = &blocks[i];
            (
                blocks[ti].rect.y0,
                b.zone.eq_ignore_ascii_case("FRONTMATTER")
                    && b.role == "body_paragraph"
                    && b.rect.y0 < blocks[ti].rect.y0,
            )
        };
        let _ = ty0;
        if demote {
            let bid = blocks[i].block_id.clone();
            blocks[i].role = "frontmatter_noise".to_string();
            warnings.push(format!(
                "block {bid}: demoted frontmatter body above paper title"
            ));
        }
    }

    blocks.sort_by(|a, b| {
        (a.reading_order, a.page)
            .cmp(&(b.reading_order, b.page))
            .then(
                a.rect
                    .y0
                    .partial_cmp(&b.rect.y0)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
            .then(
                a.rect
                    .x0
                    .partial_cmp(&b.rect.x0)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
    });

    let by_page_id: HashMap<(u32, String), &Block> = blocks
        .iter()
        .map(|b| {
            let (_, bare) = parse_qualified_block_id(Some(&Value::String(b.block_id.clone())));
            ((b.page, bare), b)
        })
        .collect();
    let by_id: HashMap<&str, &Block> = blocks.iter().map(|b| (b.block_id.as_str(), b)).collect();
    let resolve_block = |page: u32, raw_bid: &str| -> Option<&Block> {
        let (pg_opt, bare) = parse_qualified_block_id(Some(&Value::String(raw_bid.to_string())));
        let pg = pg_opt.unwrap_or(page);
        if pg > 0 {
            if let Some(&b) = by_page_id.get(&(pg, bare.clone())) {
                return Some(b);
            }
        }
        by_id.get(raw_bid).copied().or_else(|| {
            if has_page_local_id_collisions {
                None
            } else {
                by_id.get(bare.as_str()).copied()
            }
        })
    };
    let mut floats: Vec<FloatRegion> = Vec::new();
    if let Some(raws) = get(&resolved, "blocks").and_then(|v| v.as_array()) {
        for raw in raws {
            let raw_bid = py_str(if truthy(get(raw, "block_id")) {
                get(raw, "block_id")
            } else {
                None
            });
            let raw_pg = to_int(get(raw, "page")).unwrap_or(0).max(0) as u32;
            let Some(m) = resolve_block(raw_pg, &raw_bid) else {
                continue;
            };
            if !role_in(&m.role, FLOAT_ROLES) {
                continue;
            }
            floats.push(FloatRegion {
                float_id: m.block_id.clone(),
                kind: m.role.replace("_asset", ""),
                page: m.page,
                rect: m.rect,
                label: take_chars(&m.text, 80),
            });
        }
    }
    if let Some(figs) = get(&resolved, "figures").and_then(|v| v.as_array()) {
        for fig in figs {
            if get(fig, "page").map(|v| v.is_null()).unwrap_or(true) {
                continue;
            }
            let fig_pg = to_int(get(fig, "page")).unwrap_or(0).max(0) as u32;
            if let Some(bids) = get(fig, "asset_block_ids").and_then(|v| v.as_array()) {
                for bid in bids.clone() {
                    let bid_s = py_str(Some(&bid));
                    let Some(m) = resolve_block(fig_pg, &bid_s) else {
                        continue;
                    };
                    let intersects = floats.iter().any(|f| {
                        f.page == m.page
                            && f.kind == "figure"
                            && f.rect.intersection(&m.rect).is_some()
                    });
                    if !intersects {
                        let fid = py_str(or_chain(&[get(fig, "figure_id"), Some(&bid)]));
                        floats.push(FloatRegion {
                            float_id: fid,
                            kind: "figure".to_string(),
                            page: m.page,
                            rect: m.rect,
                            label: take_chars(&py_str(get(fig, "caption_text")), 80),
                        });
                    }
                }
            }
        }
    }
    let mut existing_float_ids: BTreeSet<String> =
        floats.iter().map(|f| f.float_id.clone()).collect();
    for ((asset_pg, bare_bid), (kind, page, label)) in &meta.assets {
        let lookup_pg = if *asset_pg > 0 {
            *asset_pg
        } else {
            (*page).max(0) as u32
        };
        let Some(m) = resolve_block(lookup_pg, bare_bid) else {
            continue;
        };
        if existing_float_ids.contains(&m.block_id) {
            continue;
        }
        if floats
            .iter()
            .any(|f| f.page == m.page && &f.kind == kind && f.rect.intersection(&m.rect).is_some())
        {
            continue;
        }
        floats.push(FloatRegion {
            float_id: m.block_id.clone(),
            kind: kind.clone(),
            page: if *page != 0 { *page as u32 } else { m.page },
            rect: m.rect,
            label: label.clone(),
        });
        existing_float_ids.insert(m.block_id.clone());
    }

    Ok(LoadedBundle {
        doc_id,
        page_sizes,
        blocks,
        floats,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_ligatures_and_ctrl() {
        assert_eq!(sanitize_text("ﬁnd \u{ad}x\u{7}"), "find x");
    }

    #[test]
    fn formula_detection() {
        assert!(looks_like_formula("E = mc^2 + 3"));
        assert!(!looks_like_formula(
            "The quick brown fox jumps over the lazy dog repeatedly."
        ));
    }

    #[test]
    fn weighted_median_picks_majority_size() {
        assert_eq!(weighted_median_size(&[(10.0, 5), (20.0, 5)]), Some(10.0));
        assert_eq!(weighted_median_size(&[(10.0, 3), (20.0, 7)]), Some(20.0));
    }

    #[test]
    fn bbox_to_rect_rejects_zero_and_inverted_areas() {
        let zero_w = serde_json::json!({"space": "pdf_user", "x0": 10.0, "y0": 10.0, "x1": 10.0, "y1": 20.0});
        assert!(bbox_to_rect(&zero_w, (595.0, 800.0), None).is_none());
        let inverted = serde_json::json!({"space": "provider", "x0": 50.0, "y0": 40.0, "x1": 10.0, "y1": 20.0});
        assert!(bbox_to_rect(&inverted, (595.0, 800.0), None).is_none());
        let ok = serde_json::json!({"space": "pdf_user", "x0": 10.0, "y0": 10.0, "x1": 50.0, "y1": 30.0});
        assert_eq!(
            bbox_to_rect(&ok, (595.0, 800.0), None),
            Some(Rect::new(10.0, 10.0, 50.0, 30.0))
        );
    }

    #[test]
    fn sup_separated_author_list_is_detected() {
        let wiley_authors = "Lipeng Wang<sup>1</sup> Shuai Lu<sup>2,3</sup> Ming Qu<sup>1</sup> Duanyang Liu<sup>4</sup> Chenyang Zhuang<sup>1,5</sup>";
        assert!(looks_like_author_or_affiliation(wiley_authors));
        assert!(!looks_like_author_or_affiliation(
            "Recent studies demonstrated enhanced chondrogenesis.<sup>1</sup> Piezoelectric scaffolds further improved outcomes.<sup>2</sup>"
        ));
    }

    #[test]
    fn page_local_block_ids_and_cross_column_merges_are_handled() {
        let tmp = std::env::temp_dir().join(format!(
            "paperforge_bundle_pagelocal_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("derived")).unwrap();
        std::fs::create_dir_all(tmp.join("evidence")).unwrap();

        let resolved = serde_json::json!({
            "doc_id": "TESTDOC",
            "blocks": [
                {
                    "block_id": "4",
                    "page": 1,
                    "role": "frontmatter_noise",
                    "text": "Origami-Folded PLLA/MXene Scaffold Promotes Cartilage Regeneration",
                    "bbox": {"space": "pdf_user", "x0": 54.0, "y0": 160.0, "x1": 540.0, "y1": 210.0},
                    "reading_order": 1
                },
                {
                    "block_id": "3",
                    "page": 2,
                    "role": "body_paragraph",
                    "text": "The photothermal effect maintains a hypoxic microenvironment. This innovative design strategy establishes a new paradigm for cartilage tissue engineering.",
                    "bbox": {"space": "pdf_user", "x0": 54.0, "y0": 600.0, "x1": 297.0, "y1": 725.0},
                    "reading_order": 2
                },
                {
                    "block_id": "4",
                    "page": 2,
                    "role": "unknown",
                    "text": "",
                    "bbox": {"space": "pdf_user", "x0": 314.0, "y0": 41.0, "x1": 558.0, "y1": 61.0},
                    "reading_order": 3
                },
                {
                    "block_id": "4",
                    "page": 4,
                    "role": "unknown",
                    "text": "Scale bar 100 um",
                    "bbox": {"space": "pdf_user", "x0": 100.0, "y0": 100.0, "x1": 180.0, "y1": 115.0},
                    "reading_order": 4
                }
            ],
            "figures": [
                {
                    "figure_id": "fig_1",
                    "page": 4,
                    "inner_text_block_ids": ["4"]
                }
            ]
        });
        std::fs::write(
            tmp.join("derived").join("resolved_document.json"),
            serde_json::to_string_pretty(&resolved).unwrap(),
        )
        .unwrap();

        let evidence = serde_json::json!({
            "pages": [
                {
                    "page": 1,
                    "page_width_pt": 595.0,
                    "page_height_pt": 790.0,
                    "spans_by_block": {
                        "4": [{"text": "Origami-Folded PLLA/MXene Scaffold Promotes Cartilage Regeneration", "size": 18.0, "bbox": {"space": "pdf_user", "x0": 54.0, "y0": 160.0, "x1": 540.0, "y1": 210.0}}]
                    }
                },
                {
                    "page": 2,
                    "page_width_pt": 595.0,
                    "page_height_pt": 790.0,
                    "spans_by_block": {
                        "3": [{"text": "The photothermal effect maintains a hypoxic microenvironment. This inno\u{0002}", "size": 9.0, "bbox": {"space": "pdf_user", "x0": 54.0, "y0": 600.0, "x1": 297.0, "y1": 725.0}}],
                        "4": [{"text": "vative design strategy establishes a new paradigm for cartilage tissue engineering.", "size": 9.0, "bbox": {"space": "pdf_user", "x0": 314.0, "y0": 41.0, "x1": 558.0, "y1": 61.0}}]
                    }
                },
                {
                    "page": 4,
                    "page_width_pt": 595.0,
                    "page_height_pt": 790.0,
                    "spans_by_block": {}
                }
            ]
        });
        std::fs::write(
            tmp.join("evidence").join("document_evidence.json"),
            serde_json::to_string_pretty(&evidence).unwrap(),
        )
        .unwrap();

        let loaded = load_bundle(&tmp, None).unwrap();
        let _ = std::fs::remove_dir_all(&tmp);

        let p1_title = loaded.blocks.iter().find(|b| b.block_id == "p1:4").unwrap();
        assert_eq!(p1_title.role, "paper_title");

        let p2_left = loaded.blocks.iter().find(|b| b.block_id == "p2:3").unwrap();
        assert_eq!(p2_left.role, "body_paragraph");
        assert!(!p2_left.text.contains("cartilage tissue engineering"));

        let p2_right = loaded.blocks.iter().find(|b| b.block_id == "p2:4").unwrap();
        assert_eq!(p2_right.role, "body_paragraph");
        assert!(p2_right.text.contains("cartilage tissue engineering"));

        let p4_inner = loaded.blocks.iter().find(|b| b.block_id == "p4:4").unwrap();
        assert_eq!(p4_inner.role, "figure_inner_text");
    }

    #[test]
    fn read_json_loose_warns_on_invalid_json() {
        let tmp = std::env::temp_dir().join(format!(
            "paperforge_bundle_loose_{}.json",
            std::process::id()
        ));
        std::fs::write(&tmp, "{invalid json").unwrap();
        let mut warnings = Vec::new();
        let val = read_json_loose(&tmp, &mut warnings);
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(val, Value::Object(Default::default()));
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("invalid JSON"));
    }

    #[test]
    fn table_cell_extraction_preserves_numeric_columns_and_splits_glued_stats() {
        let tmp = std::env::temp_dir().join(format!(
            "paperforge_bundle_table_cells_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("derived")).unwrap();
        std::fs::create_dir_all(tmp.join("evidence")).unwrap();

        let resolved = serde_json::json!({
            "doc_id": "TABLETEST",
            "blocks": [
                {
                    "block_id": "3",
                    "page": 1,
                    "role": "table_asset",
                    "text": "Variable HR P Value",
                    "bbox": {"space": "pdf_user", "x0": 60.0, "y0": 75.0, "x1": 550.0, "y1": 220.0},
                    "reading_order": 1
                }
            ]
        });
        std::fs::write(
            tmp.join("derived").join("resolved_document.json"),
            serde_json::to_string_pretty(&resolved).unwrap(),
        )
        .unwrap();

        let evidence = serde_json::json!({
            "pages": [
                {
                    "page": 1,
                    "page_width_pt": 595.0,
                    "page_height_pt": 790.0,
                    "spans_by_block": {
                        "3": [
                            {"text": "Variable", "size": 9.0, "is_bold": true, "bbox": {"space": "pdf_user", "x0": 60.5, "y0": 96.0, "x1": 100.0, "y1": 103.0}},
                            {"text": "HR", "size": 9.0, "is_bold": true, "bbox": {"space": "pdf_user", "x0": 211.5, "y0": 96.0, "x1": 228.0, "y1": 103.0}},
                            {"text": "P Value", "size": 9.0, "is_bold": true, "bbox": {"space": "pdf_user", "x0": 300.5, "y0": 96.0, "x1": 335.0, "y1": 103.0}},
                            {"text": "Clinical features", "size": 9.0, "is_bold": true, "bbox": {"space": "pdf_user", "x0": 60.9, "y0": 110.4, "x1": 132.0, "y1": 117.0}},
                            {"text": "Age", "size": 9.0, "is_bold": false, "bbox": {"space": "pdf_user", "x0": 71.5, "y0": 122.2, "x1": 84.8, "y1": 130.7}},
                            {"text": "1.03 (1.00, 1.07)", "size": 9.0, "is_bold": false, "bbox": {"space": "pdf_user", "x0": 211.5, "y0": 122.0, "x1": 269.6, "y1": 129.8}},
                            {"text": ".07", "size": 9.0, "is_bold": false, "bbox": {"space": "pdf_user", "x0": 300.5, "y0": 122.0, "x1": 315.0, "y1": 129.8}},
                            {"text": "Male sex", "size": 9.0, "is_bold": false, "bbox": {"space": "pdf_user", "x0": 72.0, "y0": 133.4, "x1": 101.9, "y1": 140.0}},
                            {"text": "1.96 (0.82, 4.69)", "size": 9.0, "is_bold": false, "bbox": {"space": "pdf_user", "x0": 211.5, "y0": 133.4, "x1": 269.6, "y1": 140.0}},
                            {"text": "Peritumoral arterial hyperenhancement 1.64 (0.83, 3.22)", "size": 9.0, "is_bold": false, "bbox": {"space": "pdf_user", "x0": 72.1, "y0": 152.4, "x1": 269.6, "y1": 161.2}},
                            {"text": ".15", "size": 9.0, "is_bold": false, "bbox": {"space": "pdf_user", "x0": 300.5, "y0": 152.4, "x1": 315.0, "y1": 161.2}}
                        ]
                    }
                }
            ]
        });
        std::fs::write(
            tmp.join("evidence").join("document_evidence.json"),
            serde_json::to_string_pretty(&evidence).unwrap(),
        )
        .unwrap();

        let loaded = load_bundle(&tmp, None).unwrap();
        let cells: Vec<&Block> = loaded
            .blocks
            .iter()
            .filter(|b| b.role == "table_cell")
            .collect();
        // Pure numeric / abbreviation cells (`HR`, `1.03...`, `.07`, `.15`) must never be emitted.
        assert!(cells.iter().all(|c| !c.text.contains("1.03")));
        assert!(cells.iter().all(|c| !c.text.contains("1.64")));
        // Glued trailing stat is cleanly stripped and rect stays left of numeric column (211.5).
        let peri = cells
            .iter()
            .find(|c| c.text.starts_with("Peritumoral"))
            .expect("Peritumoral label cell");
        assert_eq!(peri.text, "Peritumoral arterial hyperenhancement");
        assert!(peri.rect.x1 <= 209.0, "got x1={}", peri.rect.x1);
        // Solo group header `Clinical features` must stay inside first column (< 211.5).
        let group = cells
            .iter()
            .find(|c| c.text == "Clinical features")
            .expect("Clinical features group header");
        assert!(group.rect.x1 <= 209.0, "got x1={}", group.rect.x1);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn table_cell_hardening_guards_glued_rows_stacked_labels_and_thresholds() {
        let tmp = std::env::temp_dir().join(format!(
            "paperforge_bundle_table_hardening_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("derived")).unwrap();
        std::fs::create_dir_all(tmp.join("evidence")).unwrap();

        let resolved = serde_json::json!({
            "doc_id": "TABLEHARD",
            "blocks": [
                {
                    "block_id": "p1_badge",
                    "page": 1,
                    "role": "subsection_heading",
                    "text": "check for updates",
                    "bbox": {"space": "pdf_user", "x0": 52.0, "y0": 444.0, "x1": 90.0, "y1": 462.0},
                    "reading_order": 1
                },
                {
                    "block_id": "p1_tbl",
                    "page": 1,
                    "role": "table_asset",
                    "text": "Table",
                    "bbox": {"space": "pdf_user", "x0": 40.0, "y0": 250.0, "x1": 550.0, "y1": 570.0},
                    "reading_order": 2
                }
            ]
        });
        std::fs::write(
            tmp.join("derived").join("resolved_document.json"),
            serde_json::to_string_pretty(&resolved).unwrap(),
        )
        .unwrap();

        let evidence = serde_json::json!({
            "pages": [
                {
                    "page": 1,
                    "page_width_pt": 595.0,
                    "page_height_pt": 790.0,
                    "spans_by_block": {
                        "p1_tbl": [
                            // Glued full-row multi-stat span (Table 3) must NOT be collapsed.
                            {"text": "Apnoea–hypopnoea index 7 (2–22) 7 (2–21) 8 (2–28) 0.151", "size": 9.0, "is_bold": false, "bbox": {"space": "pdf_user", "x0": 60.0, "y0": 260.0, "x1": 530.0, "y1": 269.0}},
                            // Glued DNA primer row (Table 1) must NOT be collapsed.
                            {"text": "Aggrecan GCTACGGAGACAAGGATGAGTTC L38480", "size": 9.0, "is_bold": false, "bbox": {"space": "pdf_user", "x0": 42.0, "y0": 280.0, "x1": 540.0, "y1": 288.0}},
                            // Stacked multi-row label next to antihypertensive (Table 4): label must NOT expand past x=156.
                            {"text": "antihypertensivetreatments", "size": 8.0, "is_bold": false, "bbox": {"space": "pdf_user", "x0": 50.0, "y0": 490.0, "x1": 108.0, "y1": 504.0}},
                            {"text": "0 (n = 533)1 (n = 510)2 (n = 236)", "size": 8.0, "is_bold": false, "bbox": {"space": "pdf_user", "x0": 159.0, "y0": 478.0, "x1": 195.0, "y1": 501.0}},
                            {"text": "38.0%", "size": 8.0, "is_bold": false, "bbox": {"space": "pdf_user", "x0": 243.0, "y0": 478.0, "x1": 263.0, "y1": 484.0}},
                            {"text": "36.3%", "size": 8.0, "is_bold": false, "bbox": {"space": "pdf_user", "x0": 243.0, "y0": 486.0, "x1": 263.0, "y1": 492.0}},
                            {"text": "16.8%", "size": 8.0, "is_bold": false, "bbox": {"space": "pdf_user", "x0": 243.0, "y0": 494.0, "x1": 263.0, "y1": 500.0}},
                            // Clinical threshold continuation (Table 5): `without ODI ≥` + `15/h` must merge!
                            {"text": "without ODI ", "size": 9.0, "is_bold": false, "bbox": {"space": "pdf_user", "x0": 41.4, "y0": 558.9, "x1": 92.0, "y1": 565.6}},
                            {"text": "≥ ", "size": 9.3, "is_bold": false, "bbox": {"space": "pdf_user", "x0": 95.2, "y0": 559.5, "x1": 101.6, "y1": 566.7}},
                            {"text": "15/h", "size": 9.0, "is_bold": false, "bbox": {"space": "pdf_user", "x0": 104.5, "y0": 558.9, "x1": 123.5, "y1": 566.5}}
                        ]
                    }
                }
            ]
        });
        std::fs::write(
            tmp.join("evidence").join("document_evidence.json"),
            serde_json::to_string_pretty(&evidence).unwrap(),
        )
        .unwrap();

        let loaded = load_bundle(&tmp, None).unwrap();
        let _ = std::fs::remove_dir_all(&tmp);

        let badge = loaded
            .blocks
            .iter()
            .find(|b| b.block_id == "p1_badge")
            .unwrap();
        assert_eq!(badge.role, "frontmatter_noise");

        let cells: Vec<&Block> = loaded
            .blocks
            .iter()
            .filter(|b| b.role == "table_cell")
            .collect();
        assert!(
            cells.iter().all(|c| !c.text.contains("Apnoea")),
            "glued stat row should be skipped: {cells:?}"
        );
        assert!(
            cells
                .iter()
                .all(|c| !c.text.contains("GCTACGGAGACAAGGATGAGTTC")),
            "glued DNA row should be skipped"
        );
        let anti = cells
            .iter()
            .find(|c| c.text.contains("antihypertensive"))
            .expect("antihypertensive cell");
        assert!(
            anti.rect.x1 <= 156.5,
            "antihypertensive rect must not expand over column 2 (x0=159): got x1={}",
            anti.rect.x1
        );
        let odi = cells
            .iter()
            .find(|c| c.text.contains("without ODI"))
            .expect("without ODI cell");
        assert!(
            odi.text.contains("15/h"),
            "clinical threshold 15/h must stay merged with `without ODI ≥`: got {:?}",
            odi.text
        );
    }

    #[test]
    fn page1_author_roster_classifier_happy_paths_and_anti_false_positives() {
        // Happy paths: personal author-name rosters across major publishers.
        let positives = [
            "Wei Zhang,1,2 Li Chen,1* Kenji Tanaka,2 and David Smith3",
            "J. Doe, A. B. Smith, C. Wang",
            "Wei Zhang*,1,2, Li Chen1,†, Kenji Tanaka2,‡, and David Smith3",
            "Lipeng Wang<sup>1</sup> Shuai Lu<sup>2,3</sup> Ming Qu<sup>1</sup> Duanyang Liu<sup>4</sup> Chenyang Zhuang<sup>1,5</sup>",
            "Wei Zhang (ORCID: 0000-0001-2345-6789), Li Chen, David Smith",
            "Wei Zhang¹˒², Li Chen¹*, Kenji Tanaka², and David Smith³",
            "J.-H. Kim, S. Y. Park, M. K. Lee*",
            "Jan van der Berg, Maria de la Cruz, and Jean-Luc Picard",
            "Eun Sun Choi, MD 1 • Boyeon Koo, MD 1,2 • Jihoon Park, PhD 2",
            "Wei Zhang, Li Chen, Kenji Tanaka, and David Smith",
            "Wei Zhang$^{1,2}$, Li Chen$^{1*}$, and David Smith$^{3}$",
            "Wei Zhang iD 1,2, Li Chen iD 1*, David Smith 2",
        ];
        for sample in positives {
            assert!(
                looks_like_page1_author_roster(sample),
                "expected author roster to be detected: {sample:?}"
            );
        }

        // Anti-false-positive guardrails: titles, abstracts, institutions, clinical trials, prose.
        let negatives = [
            // Short & comma-separated article titles
            "Attention Is All You Need",
            "Deep Residual Learning for Image Recognition",
            "Quantum Computing, Machine Learning, and Materials Discovery",
            "Synthesis, Characterization, and Applications of Perovskite Solar Cells",
            "Graphene Oxide, Carbon Nanotubes, and MXene Composites",
            "Large Language Models in Clinical Medicine",
            // Abstracts starting with proper nouns or institutions
            "Stanford University and MIT researchers demonstrate a scalable foundation model.",
            "National Institutes of Health guidelines recommend early screening.",
            "Abstract: Wei Zhang and David Smith show that self-attention improves accuracy.",
            "Background: Alzheimer's disease affects millions worldwide.",
            // Clinical trial & cohort names
            "KEYNOTE-024, CheckMate-067, and IMpower150 demonstrated improved survival.",
            "The Framingham Heart Study, Nurses' Health Study, and UK Biobank cohorts.",
            "RECOVERY, SOLIDARITY, and ACTT-1",
            // Normal prose sentences with verbs
            "John Smith and Jane Doe demonstrated improved accuracy.",
            "Alice Wang proposed a novel approach for medical segmentation.",
            // Keywords & affiliations with descriptive text
            "Keywords: deep learning, medical imaging, transformers, segmentation",
            "Department of Chemistry, Massachusetts Institute of Technology, Cambridge, MA 02139, USA",
        ];
        for sample in negatives {
            assert!(
                !looks_like_page1_author_roster(sample),
                "false positive on non-author text: {sample:?}"
            );
        }
    }

    #[test]
    fn demote_page1_author_rosters_skips_authors_but_preserves_title_abstract_and_body() {
        let mut blocks = vec![
            Block {
                block_id: "p1_title".into(),
                page: 1,
                role: "paper_title".into(),
                zone: "FRONTMATTER".into(),
                text: "Quantum Computing, Machine Learning, and Materials Discovery".into(),
                rect: Rect::new(42.0, 60.0, 553.0, 110.0),
                reading_order: 1,
                font_size: 18.0,
                ..Default::default()
            },
            Block {
                block_id: "p1_authors".into(),
                page: 1,
                role: "body_paragraph".into(),
                // Simulate OCR tagging author line with `zone = "body"` instead of FRONTMATTER.
                zone: "body".into(),
                text: "Wei Zhang,1,2 Li Chen,1* Kenji Tanaka,2 and David Smith3".into(),
                rect: Rect::new(42.0, 118.0, 553.0, 145.0),
                reading_order: 2,
                font_size: 10.5,
                ..Default::default()
            },
            Block {
                block_id: "p1_abs".into(),
                page: 1,
                role: "abstract_body".into(),
                zone: "body".into(),
                text: "Stanford University and MIT researchers demonstrate high-efficiency catalysts."
                    .into(),
                rect: Rect::new(42.0, 175.0, 285.0, 320.0),
                reading_order: 3,
                font_size: 9.5,
                ..Default::default()
            },
            Block {
                block_id: "p1_body".into(),
                page: 1,
                role: "body_paragraph".into(),
                zone: "body".into(),
                text: "In recent years, Wei Zhang and David Smith demonstrated notable progress in solid-state batteries across multiple benchmarks.".into(),
                rect: Rect::new(304.0, 175.0, 553.0, 340.0),
                reading_order: 4,
                font_size: 10.0,
                ..Default::default()
            },
        ];
        let page_sizes: BTreeMap<u32, (f64, f64)> = [(1, (595.0, 842.0))].into_iter().collect();
        let mut warnings = Vec::new();
        demote_page1_author_rosters(&mut blocks, &page_sizes, &mut warnings);

        assert_eq!(blocks[0].role, "paper_title");
        assert_eq!(blocks[1].role, "frontmatter_noise");
        assert_eq!(blocks[2].role, "abstract_body");
        assert_eq!(blocks[3].role, "body_paragraph");
        assert!(warnings.iter().any(|w| w.contains("p1_authors")));

        // Verify end-to-end: build_layout + build_units skips p1_authors while keeping title/abstract/body.
        let bundle = LoadedBundle {
            doc_id: "author_guard".into(),
            page_sizes,
            blocks,
            floats: vec![],
            warnings,
        };
        let layout = crate::layout::build_layout(&bundle);
        let units = crate::units::build_units(&layout);
        assert!(
            units
                .iter()
                .all(|u| !u.block_ids.iter().any(|id| id == "p1_authors")),
            "Page-1 author roster must not appear in translation units: {units:?}"
        );
        assert!(units
            .iter()
            .any(|u| u.block_ids.iter().any(|id| id == "p1_title")));
        assert!(units
            .iter()
            .any(|u| u.block_ids.iter().any(|id| id == "p1_abs")));
        assert!(units
            .iter()
            .any(|u| u.block_ids.iter().any(|id| id == "p1_body")));
    }
}
