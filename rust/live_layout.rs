//! Unified Live Translation Layout Engine (`trans-layout.json` IR v1).
//!
//! Produces a lightweight, block-level JSON IR (~30-60 KB/paper) aligned with
//! `paperforge-ocr-rs` `derived/blocks.structured.jsonl` (supporting both
//! `SpaceBBox` objects and legacy `[x0, y0, x1, y1]` arrays). Enables zero-reload
//! switching between Original / Overlay / Bilingual / Side-by-Side modes and
//! incremental viewport-first per-page translation with block-level caching.

use crate::models::{
    role_in, TranslationUnit, CAPTION_ROLES, FLOAT_ROLES, FORMULA_ROLES, HEADING_ROLES,
};
use crate::translate::TranslationProvider;
use crate::typeset::{approx_char_em, is_cjk, strip_rich_tags};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const LIVE_LAYOUT_SCHEMA_VERSION: u32 = 1;
pub const DRY_RUN_MODEL: &str = "dry-run";
const DEFAULT_PAGE_PT: (f64, f64) = (595.276, 790.866);

/// Roles that must never be covered by translated text overlays.
const PRESERVE_MASK_ROLES: &[&str] = &[
    "figure",
    "figure_asset",
    "figure_inner_text",
    "table",
    "table_asset",
    "formula",
    "equation",
    "display_equation",
    "math_block",
    "math",
    "page_header",
    "page_footer",
    "page_number",
    "watermark",
];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TransLayout {
    pub schema_version: u32,
    pub doc_id: String,
    pub target_lang: String,
    pub model: String,
    pub page_count: u32,
    pub translated_pages: Vec<u32>,
    pub blocks: Vec<LiveLayoutBlock>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct LiveLayoutBlock {
    pub block_id: String,
    pub page: u32,
    pub reading_order: i64,
    pub role: String,
    pub source_bbox: [f64; 4],
    pub source_text: String,
    pub translated_text: String,
    pub fitted_font_size_pt: f64,
    pub line_count_est: u32,
    pub overflow_policy: String,
    pub preserve_original_mask: bool,
    pub status: String,
    pub source_hash: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LiveLayoutStats {
    pub total_blocks: usize,
    pub translated: usize,
    pub cached: usize,
    pub preserved: usize,
    pub skipped: usize,
    pub pending: usize,
    pub provider_calls: usize,
}

#[derive(Clone, Debug)]
pub struct LiveLayoutRequest {
    pub bundle_dir: PathBuf,
    pub pages: Option<Vec<u32>>,
    pub source_lang: String,
    pub target_lang: String,
    pub model: String,
    pub dry_run: bool,
    pub out_path: PathBuf,
    pub glossary: BTreeMap<String, String>,
}

#[derive(Clone, Debug)]
struct SourceBlock {
    block_id: String,
    page: u32,
    reading_order: i64,
    original_index: usize,
    role: String,
    source_bbox: [f64; 4],
    text: String,
    font_size: Option<f64>,
    heading_level: Option<u32>,
}

/// Discover `blocks.structured.jsonl` in canonical priority order:
/// `derived/blocks.structured.jsonl` -> `structure/blocks.structured.jsonl` -> `blocks.structured.jsonl`.
pub fn discover_blocks_file(bundle_dir: &Path) -> Result<PathBuf, String> {
    let candidates = [
        bundle_dir.join("derived").join("blocks.structured.jsonl"),
        bundle_dir.join("structure").join("blocks.structured.jsonl"),
        bundle_dir.join("blocks.structured.jsonl"),
    ];
    for candidate in &candidates {
        if candidate.is_file() {
            return Ok(candidate.clone());
        }
    }
    Err(format!(
        "could not find blocks.structured.jsonl under {} (checked derived/, structure/, and root)",
        bundle_dir.display()
    ))
}

/// Default output path for `trans-layout.json` given an OCR bundle directory.
pub fn default_out_path(bundle_dir: &Path) -> PathBuf {
    let derived = bundle_dir.join("derived");
    if derived.is_dir() {
        derived.join("trans-layout.json")
    } else {
        bundle_dir.join("trans-layout.json")
    }
}

/// Returns `true` for non-translatable visual/chrome roles that must keep original pixels visible.
pub fn should_preserve_original_mask(role: &str) -> bool {
    let normalized = role.trim().to_ascii_lowercase();
    PRESERVE_MASK_ROLES.contains(&normalized.as_str())
        || role_in(normalized.as_str(), FLOAT_ROLES)
        || role_in(normalized.as_str(), FORMULA_ROLES)
}

/// First 16 lowercase hex chars of SHA-256 over trimmed source text.
pub fn source_text_hash(text: &str) -> String {
    let digest = Sha256::digest(text.trim().as_bytes());
    let full = hex::encode(digest);
    full[..16].to_string()
}

fn round_to(value: f64, places: u32) -> f64 {
    let factor = 10f64.powi(places as i32);
    (value * factor).round() / factor
}

fn value_as_f64(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(n)) => n.as_f64().filter(|v| v.is_finite()),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok().filter(|v| v.is_finite()),
        _ => None,
    }
}

fn value_as_u32(value: Option<&Value>) -> Option<u32> {
    match value {
        Some(Value::Number(n)) => n.as_u64().and_then(|v| u32::try_from(v).ok()).or_else(|| {
            n.as_i64()
                .filter(|&v| v >= 0)
                .and_then(|v| u32::try_from(v).ok())
        }),
        Some(Value::String(s)) => s.trim().parse::<u32>().ok(),
        _ => None,
    }
}

fn value_as_i64(value: Option<&Value>) -> Option<i64> {
    match value {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn clamp_normalized_bbox(x0: f64, y0: f64, x1: f64, y1: f64) -> [f64; 4] {
    let nx0 = x0.clamp(0.0, 1.0);
    let ny0 = y0.clamp(0.0, 1.0);
    let nx1 = x1.clamp(0.0, 1.0).max(nx0);
    let ny1 = y1.clamp(0.0, 1.0).max(ny0);
    [
        round_to(nx0, 4),
        round_to(ny0, 4),
        round_to(nx1, 4),
        round_to(ny1, 4),
    ]
}

/// Normalize either a `paperforge-ocr-rs` `SpaceBBox` object or a legacy `[x0, y0, x1, y1]` array
/// into page-normalized `[0.0..=1.0]` coordinates.
pub fn normalize_bbox(raw: &Value, page_dims: (f64, f64)) -> Option<[f64; 4]> {
    let (pw, ph) = (page_dims.0.max(1.0), page_dims.1.max(1.0));
    match raw {
        Value::Object(map) => {
            let x0 = value_as_f64(map.get("x0"))?;
            let y0 = value_as_f64(map.get("y0"))?;
            let x1 = value_as_f64(map.get("x1"))?;
            let y1 = value_as_f64(map.get("y1"))?;
            let space = map
                .get("space")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let already_normalized = match space.as_str() {
                "page_normalized" => true,
                "pdf_user" | "provider" | "raster" => false,
                _ => [x0, y0, x1, y1].iter().all(|v| (-0.01..=1.05).contains(v)),
            };
            if already_normalized {
                Some(clamp_normalized_bbox(x0, y0, x1, y1))
            } else {
                Some(clamp_normalized_bbox(x0 / pw, y0 / ph, x1 / pw, y1 / ph))
            }
        }
        Value::Array(arr) if arr.len() >= 4 => {
            let x0 = value_as_f64(arr.first())?;
            let y0 = value_as_f64(arr.get(1))?;
            let x1 = value_as_f64(arr.get(2))?;
            let y1 = value_as_f64(arr.get(3))?;
            if [x0, y0, x1, y1].iter().all(|v| (-0.01..=1.05).contains(v)) {
                Some(clamp_normalized_bbox(x0, y0, x1, y1))
            } else {
                Some(clamp_normalized_bbox(x0 / pw, y0 / ph, x1 / pw, y1 / ph))
            }
        }
        _ => None,
    }
}

fn role_font_bounds(role: &str) -> (f64, f64) {
    let normalized = role.trim().to_ascii_lowercase();
    if normalized == "paper_title" {
        (9.0, 16.0)
    } else if role_in(normalized.as_str(), HEADING_ROLES) {
        (7.5, 12.5)
    } else if role_in(normalized.as_str(), CAPTION_ROLES) {
        (6.0, 9.0)
    } else if normalized == "footnote" {
        (5.5, 8.0)
    } else {
        (6.0, 10.5)
    }
}

fn cjk_ratio(text: &str) -> f64 {
    let mut total = 0usize;
    let mut cjk = 0usize;
    for ch in text.chars() {
        if ch.is_whitespace() {
            continue;
        }
        total += 1;
        if is_cjk(ch) {
            cjk += 1;
        }
    }
    if total == 0 {
        0.0
    } else {
        cjk as f64 / total as f64
    }
}

/// Estimate wrapped line count using `typeset::approx_char_em` widths.
fn estimate_wrapped_lines(text: &str, font_size_pt: f64, box_width_pt: f64) -> u32 {
    let plain = strip_rich_tags(text);
    if plain.trim().is_empty() {
        return 0;
    }
    let avail = box_width_pt.max(font_size_pt.max(1.0));
    let mut total_lines = 0u32;
    for paragraph in plain.split('\n') {
        let trimmed = paragraph.trim();
        if trimmed.is_empty() {
            total_lines += 1;
            continue;
        }
        let mut line_w = 0.0f64;
        let mut lines = 1u32;
        let mut chars = trimmed.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch.is_whitespace() {
                let space_w = approx_char_em(ch) * font_size_pt;
                if line_w + space_w > avail && line_w > 0.0 {
                    lines += 1;
                    line_w = 0.0;
                } else {
                    line_w += space_w;
                }
                continue;
            }
            if is_cjk(ch) {
                let w = approx_char_em(ch) * font_size_pt;
                if line_w > 0.0 && line_w + w > avail {
                    lines += 1;
                    line_w = w;
                } else {
                    line_w += w;
                }
            } else {
                // Group contiguous non-CJK, non-whitespace characters as a word.
                let mut word_w = approx_char_em(ch) * font_size_pt;
                while let Some(&next) = chars.peek() {
                    if next.is_whitespace() || is_cjk(next) {
                        break;
                    }
                    chars.next();
                    word_w += approx_char_em(next) * font_size_pt;
                }
                if line_w > 0.0 && line_w + word_w > avail {
                    lines += 1;
                    line_w = 0.0;
                }
                if word_w > avail {
                    let extra = (word_w / avail).ceil() as u32;
                    lines += extra.saturating_sub(1);
                    line_w = word_w % avail;
                } else {
                    line_w += word_w;
                }
            }
        }
        total_lines += lines;
    }
    total_lines.max(1)
}

/// Deterministically compute `(fitted_font_size_pt, line_count_est, overflow_policy)`
/// from a normalized bbox and text using CJK/Latin width ratios from `typeset.rs`.
pub fn estimate_fit(
    text: &str,
    role: &str,
    source_bbox: [f64; 4],
    page_dims_pt: (f64, f64),
    hint_font_size: Option<f64>,
) -> (f64, u32, String) {
    let (min_fs, max_fs) = role_font_bounds(role);
    let start_fs = hint_font_size
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| v.clamp(min_fs, max_fs))
        .unwrap_or(max_fs);
    if should_preserve_original_mask(role) {
        return (round_to(start_fs, 1), 0, "preserve".to_string());
    }
    if text.trim().is_empty() {
        return (round_to(start_fs, 1), 0, "fit_box".to_string());
    }
    let (pw, ph) = (page_dims_pt.0.max(1.0), page_dims_pt.1.max(1.0));
    let box_w_pt = ((source_bbox[2] - source_bbox[0]).max(0.01) * pw).max(12.0);
    let box_h_pt = ((source_bbox[3] - source_bbox[1]).max(0.005) * ph).max(8.0);
    let line_height_factor = if cjk_ratio(text) >= 0.25 { 1.32 } else { 1.22 };

    let mut fs = start_fs;
    while fs >= min_fs - 1e-6 {
        let clamped_fs = fs.max(min_fs);
        let lines = estimate_wrapped_lines(text, clamped_fs, box_w_pt);
        let needed_h = lines as f64 * clamped_fs * line_height_factor;
        if needed_h <= box_h_pt * 1.02 {
            return (round_to(clamped_fs, 1), lines, "fit_box".to_string());
        }
        if clamped_fs <= min_fs + 1e-6 {
            return (round_to(min_fs, 1), lines, "clamp_min".to_string());
        }
        fs -= 0.25;
    }
    let lines = estimate_wrapped_lines(text, min_fs, box_w_pt);
    (round_to(min_fs, 1), lines, "clamp_min".to_string())
}

fn unit_kind_for_role(role: &str) -> &'static str {
    let normalized = role.trim().to_ascii_lowercase();
    if normalized == "paper_title" {
        "title"
    } else if role_in(normalized.as_str(), HEADING_ROLES) {
        "heading"
    } else if role_in(normalized.as_str(), CAPTION_ROLES) {
        "caption"
    } else if normalized == "footnote" {
        "footnote"
    } else {
        "paragraph"
    }
}

fn read_json_object(path: &Path) -> Option<serde_json::Map<String, Value>> {
    let raw = fs::read_to_string(path).ok()?;
    match serde_json::from_str::<Value>(&raw).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

fn read_evidence_page_sizes(bundle_dir: &Path) -> BTreeMap<u32, (f64, f64)> {
    let mut out = BTreeMap::new();
    let Some(doc) = read_json_object(&bundle_dir.join("evidence").join("document_evidence.json"))
    else {
        return out;
    };
    let Some(pages) = doc.get("pages").and_then(Value::as_array) else {
        return out;
    };
    for page_val in pages {
        let Some(page) = value_as_u32(page_val.get("page")).filter(|&p| p > 0) else {
            continue;
        };
        let w = value_as_f64(page_val.get("page_width_pt")).unwrap_or(0.0);
        let h = value_as_f64(page_val.get("page_height_pt")).unwrap_or(0.0);
        if w > 0.0 && h > 0.0 {
            out.insert(page, (w, h));
        }
    }
    out
}

fn read_doc_id(bundle_dir: &Path, first_row_doc_id: Option<&str>) -> String {
    for rel in [
        Path::new("derived").join("resolved_document.json"),
        PathBuf::from("bundle.manifest.json"),
    ] {
        if let Some(obj) = read_json_object(&bundle_dir.join(rel)) {
            if let Some(id) = obj
                .get("doc_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return id.to_string();
            }
        }
    }
    if let Some(id) = first_row_doc_id.map(str::trim).filter(|s| !s.is_empty()) {
        return id.to_string();
    }
    bundle_dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "document".to_string())
}

fn load_source_blocks(
    bundle_dir: &Path,
    blocks_path: &Path,
    page_sizes_pt: &BTreeMap<u32, (f64, f64)>,
) -> Result<(String, Vec<SourceBlock>, u32), String> {
    let file = fs::File::open(blocks_path)
        .map_err(|e| format!("failed to open {}: {e}", blocks_path.display()))?;
    let reader = BufReader::new(file);
    let mut blocks = Vec::new();
    let mut first_row_doc_id: Option<String> = None;
    let mut max_page = page_sizes_pt.keys().copied().max().unwrap_or(0);

    for (idx, line_res) in reader.lines().enumerate() {
        let line = line_res.map_err(|e| {
            format!(
                "failed to read {} line {}: {e}",
                blocks_path.display(),
                idx + 1
            )
        })?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let row: Value = serde_json::from_str(trimmed).map_err(|e| {
            format!(
                "invalid JSON in {} line {}: {e}",
                blocks_path.display(),
                idx + 1
            )
        })?;
        let Some(obj) = row.as_object() else {
            continue;
        };
        if first_row_doc_id.is_none() {
            first_row_doc_id = obj
                .get("doc_id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .filter(|s| !s.trim().is_empty());
        }
        let page = value_as_u32(obj.get("page")).unwrap_or(1).max(1);
        max_page = max_page.max(page);
        let block_id = obj
            .get("block_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("p{page}_b{}", idx + 1));
        let reading_order = value_as_i64(obj.get("reading_order"))
            .or_else(|| value_as_i64(obj.get("raw_order")))
            .unwrap_or(idx as i64);
        let role = obj
            .get("role")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("body_paragraph")
            .to_string();
        let text = obj
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let row_dims = match (
            value_as_f64(obj.get("page_width")),
            value_as_f64(obj.get("page_height")),
        ) {
            (Some(w), Some(h)) if w > 0.0 && h > 0.0 => (w, h),
            _ => page_sizes_pt.get(&page).copied().unwrap_or(DEFAULT_PAGE_PT),
        };
        let source_bbox = obj
            .get("bbox")
            .and_then(|v| normalize_bbox(v, row_dims))
            .unwrap_or([0.0, 0.0, 1.0, 0.05]);
        let font_size = value_as_f64(obj.get("font_size")).filter(|&v| v > 0.0);
        let heading_level = value_as_u32(obj.get("heading_level")).filter(|&v| v > 0);
        blocks.push(SourceBlock {
            block_id,
            page,
            reading_order,
            original_index: idx,
            role,
            source_bbox,
            text,
            font_size,
            heading_level,
        });
    }

    blocks.sort_by(|a, b| {
        a.page
            .cmp(&b.page)
            .then_with(|| a.reading_order.cmp(&b.reading_order))
            .then_with(|| a.original_index.cmp(&b.original_index))
    });
    let doc_id = read_doc_id(bundle_dir, first_row_doc_id.as_deref());
    Ok((doc_id, blocks, max_page))
}

fn load_existing_layout(path: &Path) -> Option<TransLayout> {
    if !path.is_file() {
        return None;
    }
    let raw = fs::read_to_string(path).ok()?;
    let parsed: TransLayout = serde_json::from_str(&raw).ok()?;
    if parsed.schema_version != LIVE_LAYOUT_SCHEMA_VERSION {
        return None;
    }
    Some(parsed)
}

/// Write `trans-layout.json` atomically via temp file + rename in the target directory.
pub fn write_layout_atomic(path: &Path, layout: &TransLayout) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| {
                format!(
                    "failed to create output directory {}: {e}",
                    parent.display()
                )
            })?;
        }
    }
    let payload = serde_json::to_vec(layout)
        .map_err(|e| format!("failed to serialize trans-layout.json: {e}"))?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("trans-layout.json");
    let tmp = path.with_file_name(format!("{file_name}.{}.{nanos}.tmp", std::process::id()));
    fs::write(&tmp, payload)
        .map_err(|e| format!("failed to write temp layout {}: {e}", tmp.display()))?;
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "failed to replace layout file {}: {e}",
            path.display()
        ));
    }
    Ok(())
}

/// Build (or incrementally update) `trans-layout.json` from an OCR bundle.
///
/// Reuses any cached block in `request.out_path` whose `(block_id, source_hash, target_lang)`
/// matches (`status: "cached"`, zero provider calls). Calls `on_block` for every block in reading
/// order so `--stream` mode can emit NDJSON block-by-block.
pub fn build_live_layout<F>(
    request: &LiveLayoutRequest,
    provider: &dyn TranslationProvider,
    mut on_block: F,
) -> Result<(TransLayout, LiveLayoutStats), String>
where
    F: FnMut(&LiveLayoutBlock),
{
    let blocks_path = discover_blocks_file(&request.bundle_dir)?;
    let page_sizes_pt = read_evidence_page_sizes(&request.bundle_dir);
    let (doc_id, source_blocks, max_page) =
        load_source_blocks(&request.bundle_dir, &blocks_path, &page_sizes_pt)?;

    let existing = load_existing_layout(&request.out_path);
    let cache_compatible = existing.as_ref().is_some_and(|prev| {
        prev.target_lang.eq_ignore_ascii_case(&request.target_lang)
            && (prev.model != DRY_RUN_MODEL || request.dry_run)
    });
    let mut cache_map: HashMap<String, LiveLayoutBlock> = HashMap::new();
    let mut translated_pages: BTreeSet<u32> = BTreeSet::new();
    if cache_compatible {
        if let Some(prev) = existing {
            for page in prev.translated_pages {
                translated_pages.insert(page);
            }
            for block in prev.blocks {
                cache_map.insert(block.block_id.clone(), block);
            }
        }
    }

    let requested_set: Option<BTreeSet<u32>> = request
        .pages
        .as_ref()
        .map(|pages| pages.iter().copied().collect());
    let mut page_count = max_page;
    let mut out_blocks = Vec::with_capacity(source_blocks.len());
    let mut stats = LiveLayoutStats {
        total_blocks: source_blocks.len(),
        ..Default::default()
    };

    for src in &source_blocks {
        page_count = page_count.max(src.page);
        let page_dims = page_sizes_pt
            .get(&src.page)
            .copied()
            .unwrap_or(DEFAULT_PAGE_PT);
        let source_hash = source_text_hash(&src.text);
        let preserve_mask = should_preserve_original_mask(&src.role);
        let page_requested = match &requested_set {
            None => true,
            Some(set) => set.contains(&src.page),
        };

        let live_block = if preserve_mask {
            stats.preserved += 1;
            if page_requested {
                translated_pages.insert(src.page);
            }
            let (fitted_font_size_pt, line_count_est, overflow_policy) = estimate_fit(
                &src.text,
                &src.role,
                src.source_bbox,
                page_dims,
                src.font_size,
            );
            LiveLayoutBlock {
                block_id: src.block_id.clone(),
                page: src.page,
                reading_order: src.reading_order,
                role: src.role.clone(),
                source_bbox: src.source_bbox,
                source_text: src.text.clone(),
                translated_text: String::new(),
                fitted_font_size_pt,
                line_count_est,
                overflow_policy,
                preserve_original_mask: true,
                status: "preserved".to_string(),
                source_hash,
            }
        } else if src.text.trim().is_empty() {
            stats.skipped += 1;
            if page_requested {
                translated_pages.insert(src.page);
            }
            let (fitted_font_size_pt, line_count_est, overflow_policy) = estimate_fit(
                &src.text,
                &src.role,
                src.source_bbox,
                page_dims,
                src.font_size,
            );
            LiveLayoutBlock {
                block_id: src.block_id.clone(),
                page: src.page,
                reading_order: src.reading_order,
                role: src.role.clone(),
                source_bbox: src.source_bbox,
                source_text: src.text.clone(),
                translated_text: String::new(),
                fitted_font_size_pt,
                line_count_est,
                overflow_policy,
                preserve_original_mask: false,
                status: "skipped".to_string(),
                source_hash,
            }
        } else if let Some(cached) = cache_map.get(&src.block_id).filter(|c| {
            c.source_hash == source_hash
                && !c.translated_text.is_empty()
                && matches!(c.status.as_str(), "translated" | "cached")
        }) {
            stats.cached += 1;
            translated_pages.insert(src.page);
            let (fitted_font_size_pt, line_count_est, overflow_policy) = estimate_fit(
                &cached.translated_text,
                &src.role,
                src.source_bbox,
                page_dims,
                src.font_size,
            );
            LiveLayoutBlock {
                block_id: src.block_id.clone(),
                page: src.page,
                reading_order: src.reading_order,
                role: src.role.clone(),
                source_bbox: src.source_bbox,
                source_text: src.text.clone(),
                translated_text: cached.translated_text.clone(),
                fitted_font_size_pt,
                line_count_est,
                overflow_policy,
                preserve_original_mask: false,
                status: "cached".to_string(),
                source_hash,
            }
        } else if page_requested {
            let unit = TranslationUnit {
                unit_id: src.block_id.clone(),
                kind: unit_kind_for_role(&src.role).to_string(),
                role: src.role.clone(),
                text: src.text.clone(),
                block_ids: vec![src.block_id.clone()],
                font_size: src.font_size.unwrap_or(10.0),
                heading_level: src.heading_level,
                ..Default::default()
            };
            let translated = provider.translate(
                &[unit],
                &request.source_lang,
                &request.target_lang,
                &request.glossary,
            )?;
            stats.provider_calls += 1;
            let translated_text = translated
                .into_iter()
                .next()
                .unwrap_or_default()
                .trim()
                .to_string();
            let (fitted_font_size_pt, line_count_est, overflow_policy) = estimate_fit(
                &translated_text,
                &src.role,
                src.source_bbox,
                page_dims,
                src.font_size,
            );
            stats.translated += 1;
            translated_pages.insert(src.page);
            LiveLayoutBlock {
                block_id: src.block_id.clone(),
                page: src.page,
                reading_order: src.reading_order,
                role: src.role.clone(),
                source_bbox: src.source_bbox,
                source_text: src.text.clone(),
                translated_text,
                fitted_font_size_pt,
                line_count_est,
                overflow_policy,
                preserve_original_mask: false,
                status: "translated".to_string(),
                source_hash,
            }
        } else {
            stats.pending += 1;
            let (fitted_font_size_pt, line_count_est, overflow_policy) = estimate_fit(
                &src.text,
                &src.role,
                src.source_bbox,
                page_dims,
                src.font_size,
            );
            LiveLayoutBlock {
                block_id: src.block_id.clone(),
                page: src.page,
                reading_order: src.reading_order,
                role: src.role.clone(),
                source_bbox: src.source_bbox,
                source_text: src.text.clone(),
                translated_text: String::new(),
                fitted_font_size_pt,
                line_count_est,
                overflow_policy,
                preserve_original_mask: false,
                status: "pending".to_string(),
                source_hash,
            }
        };

        on_block(&live_block);
        out_blocks.push(live_block);
    }

    let layout = TransLayout {
        schema_version: LIVE_LAYOUT_SCHEMA_VERSION,
        doc_id,
        target_lang: request.target_lang.clone(),
        model: if request.dry_run {
            DRY_RUN_MODEL.to_string()
        } else {
            request.model.clone()
        },
        page_count,
        translated_pages: translated_pages.into_iter().collect(),
        blocks: out_blocks,
    };
    write_layout_atomic(&request.out_path, &layout)?;
    Ok((layout, stats))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translate::{MockProvider, OpenAICompatProvider};
    use serde_json::json;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-tmp")
            .join(format!("live-layout-{name}-{}-{nanos}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn spawn_mock_openai_server(
        reply_prefix: &'static str,
    ) -> (String, Arc<AtomicUsize>, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let counter = Arc::new(AtomicUsize::new(0));
        let counter_bg = Arc::clone(&counter);
        let stop_after = Duration::from_secs(10);
        let started = std::time::Instant::now();
        let handle = std::thread::spawn(move || {
            while started.elapsed() < stop_after {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut buf = vec![0u8; 65536];
                        let mut read = 0usize;
                        loop {
                            match stream.read(&mut buf[read..]) {
                                Ok(0) => break,
                                Ok(n) => {
                                    read += n;
                                    let slice = &buf[..read];
                                    if let Some(hdr_end) =
                                        slice.windows(4).position(|w| w == b"\r\n\r\n")
                                    {
                                        let hdrs = String::from_utf8_lossy(&slice[..hdr_end]);
                                        let content_len = hdrs
                                            .lines()
                                            .find_map(|line| {
                                                let lower = line.to_ascii_lowercase();
                                                lower
                                                    .strip_prefix("content-length:")
                                                    .and_then(|v| v.trim().parse::<usize>().ok())
                                            })
                                            .unwrap_or(0);
                                        if read >= hdr_end + 4 + content_len {
                                            break;
                                        }
                                    }
                                    if read == buf.len() {
                                        break;
                                    }
                                }
                                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                                    std::thread::sleep(Duration::from_millis(5));
                                }
                                Err(_) => break,
                            }
                        }
                        let idx = counter_bg.fetch_add(1, Ordering::SeqCst) + 1;
                        let payload = json!({
                            "id": format!("chatcmpl-{idx}"),
                            "object": "chat.completion",
                            "choices": [{
                                "index": 0,
                                "finish_reason": "stop",
                                "message": {
                                    "role": "assistant",
                                    "content": format!("{reply_prefix}{idx}这是模拟中文学术译文。")
                                }
                            }]
                        });
                        let body = payload.to_string();
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        (format!("http://{addr}/v1"), counter, handle)
    }

    #[test]
    fn parses_space_bbox_and_legacy_array_blocks() {
        let dir = temp_dir("bbox-formats");
        let derived = dir.join("derived");
        fs::create_dir_all(&derived).unwrap();
        let rows = [
            json!({
                "block_id": "p1_b1",
                "page": 1,
                "reading_order": 1,
                "role": "body_paragraph",
                "bbox": {"space": "page_normalized", "x0": 0.08, "y0": 0.24, "x1": 0.48, "y1": 0.42},
                "text": "SpaceBBox normalized paragraph."
            }),
            json!({
                "block_id": "p1_b2",
                "page": 1,
                "reading_order": 2,
                "role": "body_paragraph",
                "bbox": {"space": "pdf_user", "x0": 60.0, "y0": 100.0, "x1": 300.0, "y1": 200.0},
                "page_width": 600.0,
                "page_height": 800.0,
                "text": "SpaceBBox pdf_user paragraph."
            }),
            json!({
                "block_id": "p1_b3",
                "page": 1,
                "reading_order": 3,
                "role": "body_paragraph",
                "bbox": [0.52, 0.20, 0.92, 0.35],
                "text": "Legacy normalized array paragraph."
            }),
            json!({
                "block_id": "p1_b4",
                "page": 1,
                "reading_order": 4,
                "role": "body_paragraph",
                "bbox": [50.0, 400.0, 350.0, 600.0],
                "page_width": 500.0,
                "page_height": 1000.0,
                "text": "Legacy pixel/provider array paragraph."
            }),
        ];
        let jsonl = rows
            .iter()
            .map(|r| r.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(derived.join("blocks.structured.jsonl"), jsonl).unwrap();

        let out_path = dir.join("trans-layout.json");
        let req = LiveLayoutRequest {
            bundle_dir: dir.clone(),
            pages: None,
            source_lang: "en".to_string(),
            target_lang: "zh".to_string(),
            model: DRY_RUN_MODEL.to_string(),
            dry_run: true,
            out_path: out_path.clone(),
            glossary: BTreeMap::new(),
        };
        let (layout, stats) = build_live_layout(&req, &MockProvider, |_| {}).unwrap();
        assert_eq!(layout.schema_version, 1);
        assert_eq!(stats.translated, 4);
        assert_eq!(layout.blocks[0].source_bbox, [0.08, 0.24, 0.48, 0.42]);
        assert_eq!(layout.blocks[1].source_bbox, [0.1, 0.125, 0.5, 0.25]);
        assert_eq!(layout.blocks[2].source_bbox, [0.52, 0.2, 0.92, 0.35]);
        assert_eq!(layout.blocks[3].source_bbox, [0.1, 0.4, 0.7, 0.6]);
        assert!(out_path.is_file());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn preserve_original_mask_skips_visual_and_chrome_roles() {
        let dir = temp_dir("mask-roles");
        let structure = dir.join("structure");
        fs::create_dir_all(&structure).unwrap();
        let rows = [
            ("p1_fig", "figure", "MRI scan"),
            ("p1_finner", "figure_inner_text", "AUC=0.94"),
            ("p1_tbl", "table", "Cohort baseline"),
            ("p1_eq", "formula", "E = mc^2"),
            ("p1_hdr", "page_header", "Nature Communications"),
            ("p1_ftr", "page_footer", "Page 1"),
            ("p1_pno", "page_number", "1"),
            ("p1_wm", "watermark", "PREPRINT"),
            (
                "p1_body",
                "body_paragraph",
                "Deep learning improved survival prediction.",
            ),
        ];
        let jsonl = rows
            .iter()
            .enumerate()
            .map(|(i, (id, role, text))| {
                json!({
                    "block_id": id,
                    "page": 1,
                    "reading_order": i,
                    "role": role,
                    "bbox": [0.1, 0.1, 0.9, 0.2],
                    "text": text,
                })
                .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(structure.join("blocks.structured.jsonl"), jsonl).unwrap();

        let req = LiveLayoutRequest {
            bundle_dir: dir.clone(),
            pages: None,
            source_lang: "en".to_string(),
            target_lang: "zh".to_string(),
            model: DRY_RUN_MODEL.to_string(),
            dry_run: true,
            out_path: dir.join("trans-layout.json"),
            glossary: BTreeMap::new(),
        };
        let (layout, stats) = build_live_layout(&req, &MockProvider, |_| {}).unwrap();
        assert_eq!(stats.preserved, 8);
        assert_eq!(stats.translated, 1);
        assert_eq!(stats.provider_calls, 1);
        for block in &layout.blocks {
            if block.block_id == "p1_body" {
                assert!(!block.preserve_original_mask);
                assert_eq!(block.status, "translated");
                assert!(!block.translated_text.is_empty());
            } else {
                assert!(
                    block.preserve_original_mask,
                    "expected mask on {}",
                    block.role
                );
                assert_eq!(block.status, "preserved");
                assert!(block.translated_text.is_empty());
                assert_eq!(block.overflow_policy, "preserve");
            }
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fitted_font_size_scales_down_for_dense_text() {
        let bbox = [0.08, 0.24, 0.48, 0.30]; // ~238pt x 47pt on A4
        let short = "简短的学术结论。";
        let long = "这是一段非常长且密集的中文医学影像研究结果说明，包含大量统计学指标、置信区间、亚组分析、外部验证队列性能以及多中心回顾性实验的关键结论。".repeat(3);

        let (fs_short, lines_short, policy_short) =
            estimate_fit(short, "body_paragraph", bbox, DEFAULT_PAGE_PT, None);
        let (fs_long, lines_long, policy_long) =
            estimate_fit(&long, "body_paragraph", bbox, DEFAULT_PAGE_PT, None);

        assert!(
            fs_short > fs_long,
            "expected short={fs_short} > long={fs_long}"
        );
        assert!(
            lines_long > lines_short,
            "expected lines_long={lines_long} > lines_short={lines_short}"
        );
        assert_eq!(policy_short, "fit_box");
        assert!(matches!(policy_long.as_str(), "fit_box" | "clamp_min"));
        assert!(fs_long >= 6.0);
    }

    #[test]
    fn incremental_pages_cache_reuse_with_mock_openai_server() {
        let (base_url, calls, _server) = spawn_mock_openai_server("译文");
        let dir = temp_dir("incremental-cache");
        let rows = [
            json!({
                "block_id": "p1_b1",
                "page": 1,
                "reading_order": 1,
                "role": "body_paragraph",
                "bbox": {"space": "page_normalized", "x0": 0.1, "y0": 0.1, "x1": 0.9, "y1": 0.2},
                "text": "Page one medical AI abstract describing model training."
            }),
            json!({
                "block_id": "p2_b1",
                "page": 2,
                "reading_order": 1,
                "role": "body_paragraph",
                "bbox": {"space": "page_normalized", "x0": 0.1, "y0": 0.1, "x1": 0.9, "y1": 0.2},
                "text": "Page two validation cohort results and confidence intervals."
            }),
        ];
        fs::write(
            dir.join("blocks.structured.jsonl"),
            rows.iter()
                .map(|r| r.to_string())
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap();

        let provider = OpenAICompatProvider::new(
            "test-key",
            base_url,
            "mock-gpt",
            Some(Duration::from_secs(5)),
        );
        let out_path = dir.join("trans-layout.json");

        // Run 1: --pages 1
        let req1 = LiveLayoutRequest {
            bundle_dir: dir.clone(),
            pages: Some(vec![1]),
            source_lang: "en".to_string(),
            target_lang: "zh".to_string(),
            model: "mock-gpt".to_string(),
            dry_run: false,
            out_path: out_path.clone(),
            glossary: BTreeMap::new(),
        };
        let (layout1, stats1) = build_live_layout(&req1, &provider, |_| {}).unwrap();
        assert_eq!(stats1.translated, 1);
        assert_eq!(stats1.cached, 0);
        assert_eq!(stats1.pending, 1);
        assert_eq!(stats1.provider_calls, 1);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(layout1.translated_pages, vec![1]);
        assert_eq!(layout1.blocks[0].status, "translated");
        assert_eq!(layout1.blocks[1].status, "pending");

        // Run 2: --pages 1,2 -> page 1 MUST be cached (0 duplicate HTTP calls), page 2 translated
        let mut streamed = Vec::new();
        let req2 = LiveLayoutRequest {
            pages: Some(vec![1, 2]),
            ..req1
        };
        let (layout2, stats2) = build_live_layout(&req2, &provider, |b| {
            streamed.push(b.block_id.clone());
        })
        .unwrap();
        assert_eq!(streamed, vec!["p1_b1", "p2_b1"]);
        assert_eq!(stats2.cached, 1);
        assert_eq!(stats2.translated, 1);
        assert_eq!(stats2.pending, 0);
        assert_eq!(stats2.provider_calls, 1);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(layout2.translated_pages, vec![1, 2]);
        assert_eq!(layout2.blocks[0].status, "cached");
        assert_eq!(
            layout2.blocks[0].translated_text,
            layout1.blocks[0].translated_text
        );
        assert_eq!(layout2.blocks[1].status, "translated");
        assert_eq!(layout2.blocks[0].source_hash.len(), 16);
        assert_eq!(layout2.blocks[1].source_hash.len(), 16);

        let _ = fs::remove_dir_all(&dir);
    }
}
