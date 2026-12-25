//! Vector-preserving PDF composition (port of `compose.py`).
//!
//! 1. Strip source text-show operators intersecting translated block rects
//!    from the original content streams (images, vector paths and coloured
//!    backgrounds are untouched; no opaque mask is drawn).
//! 2. Build a transparent printpdf overlay with only the typeset target text.
//! 3. Merge each overlay page into the source document (lopdf) as a Form
//!    XObject with recursively remapped resources; append overflow pages.
//!
//! Coordinates: layout space is displayed-page, top-left origin. Overlay
//! content is emitted in unrotated PDF user space; the /Rotate transform is
//! applied around the line origin exactly as the Python/ReportLab version.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use lopdf::content::Content;
use lopdf::content::Operation;
use lopdf::{Dictionary, Document, Object, ObjectId, Stream};
use printpdf::{
    Color, CurTransMat, Mm, Op, ParsedFont, PdfDocument, PdfFontHandle, PdfPage, PdfSaveOptions,
    Pt, Rgb, TextItem,
};

use crate::models::{is_translatable, LayoutSkeleton, Rect};
use crate::typeset::{styled_runs, FontSpec, RichRun, Script, TypesetResult, Typography};

const SCRIPT_SCALE: f64 = 0.64;
const IDENTITY: [f64; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
const DEFAULT_PAGE: (f64, f64) = (595.276, 790.866);

#[derive(Clone, Copy, Debug, PartialEq)]
struct PageGeometry {
    width: f64,
    height: f64,
    rotation: i32,
    left: f64,
    bottom: f64,
}

fn map_layout_point(x: f64, y: f64, g: &PageGeometry) -> (f64, f64) {
    match g.rotation.rem_euclid(360) {
        90 => (g.left + y, g.bottom + x),
        180 => (g.left + g.width - x, g.bottom + y),
        270 => (g.left + g.width - y, g.bottom + g.height - x),
        _ => (g.left + x, g.bottom + g.height - y),
    }
}

fn map_layout_rect(r: &Rect, g: &PageGeometry) -> [f64; 4] {
    let (x0, y0) = map_layout_point(r.x0, r.y0, g);
    let (x1, y1) = map_layout_point(r.x1, r.y1, g);
    [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)]
}

// --- lopdf helpers ---------------------------------------------------------

fn obj_f64(doc: &Document, obj: &Object) -> Option<f64> {
    match obj {
        Object::Integer(v) => Some(*v as f64),
        Object::Real(v) => Some(*v as f64),
        Object::Reference(id) => doc.get_object(*id).ok().and_then(|o| obj_f64(doc, o)),
        _ => None,
    }
}

/// Inherited dict lookup: page key, else walk /Parent chain.
fn inherited<'a>(doc: &'a Document, page_id: ObjectId, key: &[u8]) -> Option<&'a Object> {
    let mut cur = page_id;
    for _ in 0..64 {
        let dict = doc.get_dictionary(cur).ok()?;
        if let Ok(v) = dict.get(key) {
            return Some(v);
        }
        cur = dict.get(b"Parent").and_then(Object::as_reference).ok()?;
    }
    None
}

fn inherited_box(
    doc: &Document,
    page_id: ObjectId,
    key: &[u8],
) -> Option<Result<[f64; 4], String>> {
    let raw = inherited(doc, page_id, key)?;
    let arr = match raw {
        Object::Array(a) => a,
        Object::Reference(id) => match doc.get_object(*id) {
            Ok(Object::Array(a)) => a,
            _ => {
                return Some(Err(format!(
                    "invalid {} reference",
                    String::from_utf8_lossy(key)
                )))
            }
        },
        _ => {
            return Some(Err(format!(
                "invalid {} object",
                String::from_utf8_lossy(key)
            )))
        }
    };
    let nums: Vec<f64> = arr.iter().filter_map(|o| obj_f64(doc, o)).collect();
    if nums.len() < 4 || nums.iter().take(4).any(|v| !v.is_finite()) {
        return Some(Err(format!("degenerate {}", String::from_utf8_lossy(key))));
    }
    Some(Ok([
        nums[0].min(nums[2]),
        nums[1].min(nums[3]),
        nums[0].max(nums[2]),
        nums[1].max(nums[3]),
    ]))
}

fn page_geometry(doc: &Document, page_id: ObjectId) -> Result<PageGeometry, String> {
    let mb = inherited_box(doc, page_id, b"MediaBox")
        .ok_or_else(|| "page has no MediaBox".to_string())??;
    let mut box_rect = mb;
    if let Some(Ok(cb)) = inherited_box(doc, page_id, b"CropBox") {
        let ix0 = mb[0].max(cb[0]);
        let iy0 = mb[1].max(cb[1]);
        let ix1 = mb[2].min(cb[2]);
        let iy1 = mb[3].min(cb[3]);
        if ix1 > ix0 && iy1 > iy0 {
            box_rect = [ix0, iy0, ix1, iy1];
        }
    }
    let width = box_rect[2] - box_rect[0];
    let height = box_rect[3] - box_rect[1];
    if width <= 0.0 || height <= 0.0 {
        return Err("degenerate page box".into());
    }
    let rotation = inherited(doc, page_id, b"Rotate")
        .and_then(|o| obj_f64(doc, o))
        .map(|v| v as i32)
        .unwrap_or(0)
        .rem_euclid(360);
    Ok(PageGeometry {
        width,
        height,
        rotation,
        left: box_rect[0],
        bottom: box_rect[1],
    })
}

fn real(v: f64) -> Object {
    Object::Real(v as f32)
}

// --- content-stream text stripping (port of _strip_text_intersecting) ------

fn mat_mul(m1: [f64; 6], m2: [f64; 6]) -> [f64; 6] {
    let [a1, b1, c1, d1, e1, f1] = m1;
    let [a2, b2, c2, d2, e2, f2] = m2;
    [
        a1 * a2 + c1 * b2,
        b1 * a2 + d1 * b2,
        a1 * c2 + c1 * d2,
        b1 * c2 + d1 * d2,
        a1 * e2 + c1 * f2 + e1,
        b1 * e2 + d1 * f2 + f1,
    ]
}

fn mat_translate(tx: f64, ty: f64) -> [f64; 6] {
    [1.0, 0.0, 0.0, 1.0, tx, ty]
}

fn apply_mat(m: [f64; 6], x: f64, y: f64) -> (f64, f64) {
    (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
}

fn as_float(obj: &Object, default: f64) -> f64 {
    match obj {
        Object::Integer(v) => *v as f64,
        Object::Real(v) => *v as f64,
        _ => default,
    }
}

fn operand_text(obj: &Object) -> String {
    match obj {
        Object::String(bytes, _) => decode_pdf_bytes(bytes),
        _ => String::new(),
    }
}

/// Best-effort decode for width estimation only (never emitted).
/// Handles UTF-16BE BOM and 2-byte Identity-H CIDFont hex/binary strings
/// (`\x00\x34\x00\x35...`) so CID glyph runs are counted as `N/2` glyphs rather
/// than `N` ASCII characters (preventing 2x advance drift that leaves stray
/// Latin fragments unerased in the middle of CID-encoded lines).
fn decode_pdf_bytes(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_be_bytes(c))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if bytes.len() >= 2 && bytes.len().is_multiple_of(2) {
        let chunks = bytes.as_chunks::<2>().0;
        let pairs = chunks.len();
        let zero_hi = chunks.iter().filter(|c| c[0] == 0).count();
        // 2-byte CIDFont (Identity-H) Latin/symbol glyph IDs have high byte 0x00.
        if zero_hi * 5 >= pairs * 2 {
            let mut out = String::with_capacity(pairs);
            for chunk in chunks {
                let code = u16::from_be_bytes([chunk[0], chunk[1]]);
                if code == 0x0020 || code == 0x0003 {
                    out.push(' ');
                } else if (0x0021..=0x007E).contains(&code) {
                    out.push(code as u8 as char);
                } else {
                    out.push('a');
                }
            }
            return out;
        }
    }
    bytes.iter().map(|b| *b as char).collect()
}

fn char_weight(ch: char) -> f64 {
    if ch.is_whitespace() {
        return 0.30;
    }
    let c = ch as u32;
    if (0x2010..=0x2027).contains(&c)
        || (0x3000..=0x303F).contains(&c)
        || (0x3040..=0x30FF).contains(&c)
        || (0x3400..=0x4DBF).contains(&c)
        || (0x4E00..=0x9FFF).contains(&c)
        || (0xAC00..=0xD7AF).contains(&c)
        || (0xF900..=0xFAFF).contains(&c)
        || (0xFF00..=0xFFEF).contains(&c)
    {
        return 1.0;
    }
    if matches!(
        ch,
        'i' | 'l'
            | 'j'
            | 't'
            | 'f'
            | 'r'
            | 'I'
            | '1'
            | '.'
            | ','
            | ':'
            | ';'
            | '!'
            | '('
            | ')'
            | '['
            | ']'
            | '\''
            | '|'
    ) {
        return 0.28;
    }
    if ch.is_uppercase() {
        return 0.62;
    }
    0.50
}

fn text_units(text: &str) -> f64 {
    text.chars().map(char_weight).sum()
}

fn show_operand_text_and_kern(
    operands: &[Object],
    op: &str,
    font_size: f64,
    h_scale: f64,
) -> (String, f64) {
    match op {
        "Tj" | "'" => (operands.first().map(operand_text).unwrap_or_default(), 0.0),
        "\"" => (operands.get(2).map(operand_text).unwrap_or_default(), 0.0),
        "TJ" => match operands.first() {
            Some(Object::Array(items)) => {
                let mut text = String::new();
                let mut kern_pts = 0.0f64;
                for item in items {
                    match item {
                        Object::String(..) => text.push_str(&operand_text(item)),
                        Object::Integer(v) => {
                            kern_pts += -(*v as f64 / 1000.0) * font_size * h_scale;
                        }
                        Object::Real(v) => {
                            kern_pts += -(*v as f64 / 1000.0) * font_size * h_scale;
                        }
                        _ => {}
                    }
                }
                (text, kern_pts)
            }
            _ => (String::new(), 0.0),
        },
        _ => (String::new(), 0.0),
    }
}

fn text_bbox(
    text: &str,
    extra_advance: f64,
    tm: [f64; 6],
    ctm: [f64; 6],
    font_size: f64,
    h_scale: f64,
    rise: f64,
) -> Option<[f64; 4]> {
    if text.is_empty() {
        return None;
    }
    let advance = text_units(text) * font_size * h_scale + extra_advance;
    let m = mat_mul(ctm, tm);
    let pts = [
        apply_mat(m, 0.0, rise),
        apply_mat(m, advance, rise),
        apply_mat(m, 0.0, rise + font_size),
        apply_mat(m, advance, rise + font_size),
    ];
    let (mut x0, mut y0) = pts[0];
    let (mut x1, mut y1) = pts[0];
    for p in pts {
        x0 = x0.min(p.0);
        y0 = y0.min(p.1);
        x1 = x1.max(p.0);
        y1 = y1.max(p.1);
    }
    Some([x0, y0, x1, y1])
}

#[derive(Clone, Copy, Debug)]
struct EraseRect {
    bbox: [f64; 4],
    is_table_cell: bool,
}

fn find_hit_rect(bbox: [f64; 4], rects: &[EraseRect]) -> Option<EraseRect> {
    let bh = (bbox[3] - bbox[1]).abs();
    let min_ov_y = (bh * 0.30).clamp(0.5, 2.2);
    let (x0, x1) = (bbox[0] - 1.0, bbox[2] + 1.0);
    rects.iter().copied().find(|er| {
        let r = er.bbox;
        if x1 <= r[0] || x0 >= r[2] {
            return false;
        }
        let ov_y = bbox[3].min(r[3]) - bbox[1].max(r[1]);
        ov_y >= min_ov_y
    })
}

fn operands6(operands: &[Object]) -> Option<[f64; 6]> {
    if operands.len() < 6 {
        return None;
    }
    Some(std::array::from_fn(|i| as_float(&operands[i], 0.0)))
}

#[derive(Clone, Copy)]
struct GState {
    ctm: [f64; 6],
    tm: [f64; 6],
    tlm: [f64; 6],
    font_size: f64,
    h_scale: f64,
    char_spacing: f64,
    word_spacing: f64,
    leading: f64,
    rise: f64,
}

/// Pure port of the Python loop. Returns (kept operations, removed count).
fn strip_operations(ops: Vec<Operation>, rects: &[EraseRect]) -> (Vec<Operation>, usize) {
    if rects.is_empty() {
        return (ops, 0);
    }
    let mut state = GState {
        ctm: IDENTITY,
        tm: IDENTITY,
        tlm: IDENTITY,
        font_size: 1.0,
        h_scale: 1.0,
        char_spacing: 0.0,
        word_spacing: 0.0,
        leading: 0.0,
        rise: 0.0,
    };
    let mut state_stack: Vec<GState> = Vec::new();
    let mut in_text = false;
    let mut run_hit_rect: Option<EraseRect> = None;
    let mut removed = 0usize;
    let mut out: Vec<Operation> = Vec::with_capacity(ops.len());
    // Buffer simple non-text path ops (`m`, `l`, `re`) so stray hyperlink underlines
    // drawn strictly inside an erased text block are removed alongside the English text.
    let mut path_buf: Vec<Operation> = Vec::new();
    let mut path_pts: Vec<(f64, f64)> = Vec::new();
    let flush_path =
        |buf: &mut Vec<Operation>, pts: &mut Vec<(f64, f64)>, out: &mut Vec<Operation>| {
            out.append(buf);
            pts.clear();
        };

    for op in ops {
        let operator = op.operator.as_str();
        if !in_text {
            match operator {
                "m" | "l" if op.operands.len() >= 2 => {
                    let x = as_float(&op.operands[0], 0.0);
                    let y = as_float(&op.operands[1], 0.0);
                    path_pts.push(apply_mat(state.ctm, x, y));
                    path_buf.push(op);
                    continue;
                }
                "re" if op.operands.len() >= 4 => {
                    let x = as_float(&op.operands[0], 0.0);
                    let y = as_float(&op.operands[1], 0.0);
                    let w = as_float(&op.operands[2], 0.0);
                    let h = as_float(&op.operands[3], 0.0);
                    path_pts.push(apply_mat(state.ctm, x, y));
                    path_pts.push(apply_mat(state.ctm, x + w, y + h));
                    path_buf.push(op);
                    continue;
                }
                "S" | "s" | "f" | "F" | "f*" | "B" | "B*" | "b" | "b*" if !path_buf.is_empty() => {
                    let mut is_stray_underline = false;
                    if path_pts.len() >= 2 && path_pts.len() <= 4 {
                        let min_x = path_pts.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
                        let max_x = path_pts
                            .iter()
                            .map(|p| p.0)
                            .fold(f64::NEG_INFINITY, f64::max);
                        let min_y = path_pts.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
                        let max_y = path_pts
                            .iter()
                            .map(|p| p.1)
                            .fold(f64::NEG_INFINITY, f64::max);
                        let pw = max_x - min_x;
                        let ph = max_y - min_y;
                        // Thin horizontal hyperlink underline strictly inside an erased text rect,
                        // OR thin decorative vertical section-number bar (e.g. Wiley `1 | Intro`)
                        // strictly inside a short single-line heading erase rect.
                        if ph <= 2.5 && (8.0..=300.0).contains(&pw) {
                            is_stray_underline = rects.iter().any(|er| {
                                let r = er.bbox;
                                min_x >= r[0] - 2.0
                                    && max_x <= r[2] + 2.0
                                    && min_y >= r[1] - 4.0
                                    && max_y <= r[3] + 2.0
                            });
                        } else if pw <= 2.5 && (6.0..=20.0).contains(&ph) {
                            is_stray_underline = rects.iter().any(|er| {
                                let r = er.bbox;
                                let rh = (r[3] - r[1]).abs();
                                rh <= 24.0
                                    && min_x >= r[0] + 2.0
                                    && max_x <= r[2] - 2.0
                                    && min_y >= r[1] - 3.0
                                    && max_y <= r[3] + 3.0
                            });
                        }
                    }
                    if is_stray_underline {
                        path_buf.clear();
                        path_pts.clear();
                        continue;
                    }
                    flush_path(&mut path_buf, &mut path_pts, &mut out);
                    out.push(op);
                    continue;
                }
                _ => {
                    if !path_buf.is_empty() {
                        flush_path(&mut path_buf, &mut path_pts, &mut out);
                    }
                }
            }
        }
        match operator {
            "q" => state_stack.push(state),
            "Q" => {
                if let Some(saved) = state_stack.pop() {
                    state = saved;
                }
            }
            "cm" => {
                if let Some(m) = operands6(&op.operands) {
                    state.ctm = mat_mul(state.ctm, m);
                }
            }
            "BT" => {
                in_text = true;
                run_hit_rect = None;
                state.tm = IDENTITY;
                state.tlm = IDENTITY;
                out.push(op);
                continue;
            }
            "ET" => {
                in_text = false;
                run_hit_rect = None;
                out.push(op);
                continue;
            }
            _ => {}
        }
        if !in_text {
            out.push(op);
            continue;
        }
        match operator {
            "Tf" => {
                if op.operands.len() >= 2 {
                    state.font_size = as_float(&op.operands[1], 1.0).abs();
                }
                out.push(op);
            }
            "Tm" => {
                if let Some(m) = operands6(&op.operands) {
                    state.tm = m;
                    state.tlm = m;
                }
                run_hit_rect = None;
                out.push(op);
            }
            "Td" | "TD" => {
                if op.operands.len() >= 2 {
                    let (tx, ty) = (
                        as_float(&op.operands[0], 0.0),
                        as_float(&op.operands[1], 0.0),
                    );
                    state.tlm = mat_mul(state.tlm, mat_translate(tx, ty));
                    state.tm = state.tlm;
                    if operator == "TD" {
                        state.leading = -ty;
                    }
                }
                run_hit_rect = None;
                out.push(op);
            }
            "T*" => {
                state.tlm = mat_mul(state.tlm, mat_translate(0.0, -state.leading));
                state.tm = state.tlm;
                run_hit_rect = None;
                out.push(op);
            }
            "TL" => {
                if let Some(v) = op.operands.first() {
                    state.leading = as_float(v, 0.0);
                }
                out.push(op);
            }
            "Tc" => {
                if let Some(v) = op.operands.first() {
                    state.char_spacing = as_float(v, 0.0);
                }
                out.push(op);
            }
            "Tw" => {
                if let Some(v) = op.operands.first() {
                    state.word_spacing = as_float(v, 0.0);
                }
                out.push(op);
            }
            "Tz" => {
                if let Some(v) = op.operands.first() {
                    state.h_scale = as_float(v, 100.0) / 100.0;
                }
                out.push(op);
            }
            "Ts" => {
                if let Some(v) = op.operands.first() {
                    state.rise = as_float(v, 0.0);
                }
                out.push(op);
            }
            "Tj" | "TJ" | "'" | "\"" => {
                if operator == "'" || operator == "\"" {
                    if operator == "\"" && op.operands.len() >= 2 {
                        state.word_spacing = as_float(&op.operands[0], 0.0);
                        state.char_spacing = as_float(&op.operands[1], 0.0);
                    }
                    state.tlm = mat_mul(state.tlm, mat_translate(0.0, -state.leading));
                    state.tm = state.tlm;
                    run_hit_rect = None;
                }
                let (text, kern_pts) = show_operand_text_and_kern(
                    &op.operands,
                    operator,
                    state.font_size,
                    state.h_scale,
                );
                let bbox_opt = text_bbox(
                    &text,
                    kern_pts,
                    state.tm,
                    state.ctm,
                    state.font_size,
                    state.h_scale,
                    state.rise,
                );
                let mut matched_rect = bbox_opt.and_then(|b| find_hit_rect(b, rects));
                // Guard against cumulative advance overestimate on subset/CID
                // fonts with multiple consecutive Tj calls after a single Td:
                // if this Td run already hit an erase rect `r` and the drift-free
                // `tlm` anchor lies inside `r`, keep erasing the rest of that run
                // UNLESS the current bbox jumped horizontally far past `r` (e.g.
                // across columns in a table row into an untouched numeric column!).
                if matched_rect.is_none() {
                    if let Some(prev_er) = run_hit_rect {
                        let prev_r = prev_er.bbox;
                        let jumped_past_col = prev_er.is_table_cell
                            && bbox_opt.is_some_and(|b| b[0] > prev_r[2] + 12.0);
                        if jumped_past_col {
                            run_hit_rect = None;
                        } else {
                            let m_tlm = mat_mul(state.ctm, state.tlm);
                            let (ax, ay) = apply_mat(m_tlm, 0.0, state.rise);
                            if ax >= prev_r[0] - 2.0
                                && ax <= prev_r[2] + 2.0
                                && ay + state.font_size >= prev_r[1] - 2.0
                                && ay <= prev_r[3] + 2.0
                            {
                                matched_rect = Some(prev_er);
                            }
                        }
                    }
                }
                if let Some(r) = matched_rect {
                    run_hit_rect = Some(r);
                    removed += 1;
                    match operator {
                        "'" => out.push(Operation::new("T*", vec![])),
                        "\"" => {
                            if op.operands.len() >= 2 {
                                out.push(Operation::new("Tw", vec![op.operands[0].clone()]));
                                out.push(Operation::new("Tc", vec![op.operands[1].clone()]));
                            }
                            out.push(Operation::new("T*", vec![]));
                        }
                        _ => {}
                    }
                } else {
                    out.push(op);
                }
                let advance = text_units(&text) * state.font_size * state.h_scale
                    + kern_pts
                    + state.char_spacing * (text.chars().count().saturating_sub(1) as f64)
                    + state.word_spacing * (text.matches(' ').count() as f64);
                state.tm = mat_mul(state.tm, mat_translate(advance, 0.0));
            }
            _ => out.push(op),
        }
    }
    if !path_buf.is_empty() {
        out.append(&mut path_buf);
    }
    (out, removed)
}

fn strip_page_text(
    doc: &mut Document,
    page_no: u32,
    page_id: ObjectId,
    rects: &[EraseRect],
) -> Result<usize, String> {
    if rects.is_empty() {
        return Ok(0);
    }
    let has_contents = doc
        .get_dictionary(page_id)
        .map(|d| d.has(b"Contents"))
        .unwrap_or(false);
    if !has_contents {
        return Ok(0);
    }
    let content = match doc.get_and_decode_page_content(page_id) {
        Ok(c) => c,
        Err(e) => {
            eprintln!(
                "warning: page {page_no}: failed to decode content stream for text strip: {e}"
            );
            return Ok(0);
        }
    };
    let (kept, removed) = strip_operations(content.operations, rects);
    if removed == 0 {
        return Ok(0);
    }
    let encoded = (Content { operations: kept })
        .encode()
        .map_err(|e| format!("page {page_no}: failed to encode stripped content stream: {e}"))?;
    let id = doc.add_object(Object::Stream(Stream::new(Dictionary::new(), encoded)));
    let page = doc
        .get_object_mut(page_id)
        .and_then(Object::as_dict_mut)
        .map_err(|e| format!("page {page_no}: cannot update /Contents: {e}"))?;
    page.set("Contents", Object::Reference(id));
    Ok(removed)
}

// --- overlay drawing -------------------------------------------------------

struct FontCache {
    parsed: HashMap<(PathBuf, u32), ParsedFont>,
    ids: HashMap<(PathBuf, u32), printpdf::FontId>,
}

impl FontCache {
    fn id_for(
        &mut self,
        doc: &mut PdfDocument,
        spec: &FontSpec,
    ) -> Result<printpdf::FontId, String> {
        let key = (spec.path.clone(), spec.index);
        if let Some(id) = self.ids.get(&key) {
            return Ok(id.clone());
        }
        let font = self.parsed.remove(&key).or_else(|| {
            let bytes = std::fs::read(&spec.path)
                .map_err(|e| format!("cannot read font {}: {e}", spec.path.display()))
                .ok()?;
            let mut warnings = Vec::new();
            ParsedFont::from_bytes(&bytes, spec.index as usize, &mut warnings)
        });
        let font = font.ok_or_else(|| {
            format!(
                "cannot parse font {} (index {})",
                spec.path.display(),
                spec.index
            )
        })?;
        let id = doc.add_font(&font);
        self.parsed.insert(key.clone(), font);
        self.ids.insert(key, id.clone());
        Ok(id)
    }
}

fn line_runs<'a>(
    line: &'a crate::typeset::PlacedLine,
    typography: &'a Typography,
    owned: &'a mut Vec<RichRun>,
) -> &'a [RichRun] {
    if !line.runs.is_empty() {
        return &line.runs;
    }
    if owned.is_empty() {
        *owned = styled_runs(&line.text, &line.style, typography);
    }
    owned
}

fn style_rgb(style: &str, bold: bool) -> Rgb {
    if bold || style == "title" || style == "heading" || style == "table_header" {
        Rgb {
            r: 0.067,
            g: 0.094,
            b: 0.153,
            icc_profile: None,
        }
    } else if style == "caption" || style == "footnote" {
        Rgb {
            r: 0.216,
            g: 0.255,
            b: 0.317,
            icc_profile: None,
        }
    } else if style == "table_cell" {
        Rgb {
            r: 0.122,
            g: 0.161,
            b: 0.216,
            icc_profile: None,
        }
    } else {
        Rgb {
            r: 0.110,
            g: 0.122,
            b: 0.149,
            icc_profile: None,
        }
    }
}

fn draw_line(
    fonts: &mut FontCache,
    doc: &mut PdfDocument,
    line: &crate::typeset::PlacedLine,
    typography: &Typography,
    geom: &PageGeometry,
) -> Result<Vec<Op>, String> {
    let fs = line.font_size;
    let line_h = line.rect.height().max(1.0);
    let baseline_top = line.rect.y0 + (line_h - fs) / 2.0 + 0.88 * fs;
    let (ox, oy) = map_layout_point(line.rect.x0, baseline_top, geom);
    let rot = geom.rotation.rem_euclid(360);

    let mut fallback_buf: Vec<RichRun> = Vec::new();
    // Clone the small run list so borrow of `line` ends before font cache use.
    let runs: Vec<RichRun> = line_runs(line, typography, &mut fallback_buf).to_vec();
    if runs.iter().all(|r| r.text.is_empty()) {
        return Ok(Vec::new());
    }

    // Compute per-weight justification increment across CLReq CJK-safe boundaries
    // (zero extra spacing inside English words/acronyms/numbers!).
    let per_weight_extra = if line.justify && line.justify_extra > 0.0 {
        let normal_chars: Vec<char> = runs
            .iter()
            .filter(|r| r.script.is_none())
            .flat_map(|r| r.text.chars())
            .collect();
        let total_w: f64 = normal_chars
            .windows(2)
            .map(|w| crate::typeset::cjk_justify_slot_weight(w[0], w[1]))
            .sum();
        if total_w > 0.0 {
            (line.justify_extra / total_w).min(0.30 * fs)
        } else {
            0.0
        }
    } else {
        0.0
    };

    let mut ops = vec![
        Op::SaveGraphicsState,
        Op::SetTransformationMatrix {
            matrix: if rot != 0 {
                CurTransMat::TranslateRotate(Pt(ox as f32), Pt(oy as f32), rot as f32)
            } else {
                CurTransMat::Translate(Pt(ox as f32), Pt(oy as f32))
            },
        },
        Op::StartTextSection,
    ];
    let has_cjk_in_line = runs
        .iter()
        .any(|r| r.text.chars().any(crate::typeset::is_cjk_ideograph));
    let mut prev_normal_ch: Option<char> = None;
    let mut last_color: Option<(u8, u8, u8)> = None;
    for run in &runs {
        if run.text.is_empty() {
            continue;
        }
        let rgb = style_rgb(&line.style, run.bold);
        let col_key = (
            (rgb.r * 255.0) as u8,
            (rgb.g * 255.0) as u8,
            (rgb.b * 255.0) as u8,
        );
        if last_color != Some(col_key) {
            ops.push(Op::SetFillColor {
                col: Color::Rgb(rgb),
            });
            last_color = Some(col_key);
        }
        let id = fonts.id_for(doc, &run.font)?;
        let script = run.script;
        // Subtle 1.03x optical scale on inline Latin/digit runs inside CJK lines so
        // acronyms & numbers harmonize seamlessly with CJK ideograph height.
        let is_latin_inline = script.is_none()
            && has_cjk_in_line
            && !run.text.chars().any(crate::typeset::is_cjk_ideograph);
        let scale = if script.is_some() {
            SCRIPT_SCALE
        } else if is_latin_inline {
            1.03
        } else {
            1.0
        };
        let run_fs = fs * scale;
        let dy = match script {
            Some(Script::Sup) => 0.34 * fs,
            Some(Script::Sub) => -0.20 * fs,
            None => 0.0,
        };
        ops.push(Op::SetLineOffset {
            multiplier: dy as f32,
        });
        ops.push(Op::SetFont {
            font: PdfFontHandle::External(id),
            size: Pt(run_fs as f32),
        });

        if script.is_some() {
            ops.push(Op::ShowText {
                items: vec![TextItem::Text(run.text.clone())],
            });
            prev_normal_ch = None;
            continue;
        }

        // Emit precision TJ items with 盘古之白 optical kerning, consecutive CJK
        // punctuation compression, and CJK-safe justification.
        let mut items: Vec<TextItem> = Vec::new();
        let mut chunk = String::new();
        for ch in run.text.chars() {
            if let Some(prev) = prev_normal_ch {
                let mut delta_pt = crate::typeset::cjk_pair_kern_em(prev, ch) * fs;
                if per_weight_extra > 0.0 {
                    delta_pt +=
                        crate::typeset::cjk_justify_slot_weight(prev, ch) * per_weight_extra;
                }
                if delta_pt.abs() > 1e-4 {
                    if !chunk.is_empty() {
                        items.push(TextItem::Text(std::mem::take(&mut chunk)));
                    }
                    // PDF TJ offset is in thousandths of em; positive moves left, negative moves right.
                    items.push(TextItem::Offset((-delta_pt / run_fs * 1000.0) as f32));
                }
            }
            chunk.push(ch);
            prev_normal_ch = Some(ch);
        }
        if !chunk.is_empty() {
            items.push(TextItem::Text(chunk));
        }
        ops.push(Op::ShowText { items });
    }
    ops.push(Op::EndTextSection);
    ops.push(Op::RestoreGraphicsState);
    Ok(ops)
}

fn build_overlay(
    total_pages: u32,
    geoms: &BTreeMap<u32, PageGeometry>,
    typeset: &TypesetResult,
    typography: &Typography,
) -> Result<Vec<u8>, String> {
    let mut doc = PdfDocument::new("paperforge-trans overlay");
    let mut fonts = FontCache {
        parsed: HashMap::new(),
        ids: HashMap::new(),
    };
    let mut by_page: BTreeMap<u32, Vec<&crate::typeset::PlacedLine>> = BTreeMap::new();
    for line in &typeset.lines {
        by_page.entry(line.page).or_default().push(line);
    }
    for page_no in 1..=total_pages {
        let geom = geoms.get(&page_no).copied().unwrap_or(PageGeometry {
            width: DEFAULT_PAGE.0,
            height: DEFAULT_PAGE.1,
            rotation: 0,
            left: 0.0,
            bottom: 0.0,
        });
        let mut ops = vec![Op::SetFillColor {
            col: Color::Rgb(Rgb {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                icc_profile: None,
            }),
        }];
        if let Some(lines) = by_page.get(&page_no) {
            for line in lines {
                ops.extend(draw_line(&mut fonts, &mut doc, line, typography, &geom)?);
            }
        }
        doc.pages.push(PdfPage::new(
            Mm::from(Pt(geom.width as f32)),
            Mm::from(Pt(geom.height as f32)),
            ops,
        ));
    }
    let mut warnings = Vec::new();
    let opts = PdfSaveOptions {
        subset_fonts: true,
        ..Default::default()
    };
    let bytes = doc.save(&opts, &mut warnings);
    if bytes.is_empty() {
        return Err(format!(
            "overlay generation failed: {}",
            warnings
                .iter()
                .map(|w| w.msg.as_str())
                .collect::<Vec<_>>()
                .join("; ")
        ));
    }
    Ok(bytes)
}

// --- merging overlay into source -------------------------------------------

fn copy_object(
    src: &Document,
    dst: &mut Document,
    obj: &Object,
    map: &mut HashMap<ObjectId, ObjectId>,
) -> Object {
    match obj {
        Object::Reference(id) => {
            if let Some(new_id) = map.get(id) {
                return Object::Reference(*new_id);
            }
            let original = match src.get_object(*id) {
                Ok(o) => o.clone(),
                Err(_) => return Object::Null,
            };
            // Reserve first so cyclic references resolve to the new id.
            let new_id = dst.add_object(Object::Null);
            map.insert(*id, new_id);
            let copied = copy_object_inner(src, dst, &original, map);
            if let Ok(slot) = dst.get_object_mut(new_id) {
                *slot = copied;
            }
            Object::Reference(new_id)
        }
        other => copy_object_inner(src, dst, other, map),
    }
}

fn copy_object_inner(
    src: &Document,
    dst: &mut Document,
    obj: &Object,
    map: &mut HashMap<ObjectId, ObjectId>,
) -> Object {
    match obj {
        Object::Reference(_) => copy_object(src, dst, obj, map),
        Object::Array(items) => Object::Array(
            items
                .iter()
                .map(|i| copy_object(src, dst, i, map))
                .collect(),
        ),
        Object::Dictionary(dict) => Object::Dictionary(
            dict.iter()
                .map(|(k, v)| (k.clone(), copy_object(src, dst, v, map)))
                .collect::<Dictionary>(),
        ),
        Object::Stream(stream) => {
            let mut dict: Dictionary = stream
                .dict
                .iter()
                .map(|(k, v)| {
                    // Length is recomputed by Stream::new; Filter kept (bytes stay coded).
                    (k.clone(), copy_object(src, dst, v, map))
                })
                .collect();
            dict.remove(b"Length");
            Object::Stream(Stream::new(dict, stream.content.clone()))
        }
        other => other.clone(),
    }
}

/// Copies overlay page content+resources into `dst`; returns the Form XObject id.
fn overlay_as_form(
    overlay: &Document,
    overlay_page: ObjectId,
    dst: &mut Document,
    geom: &PageGeometry,
    map: &mut HashMap<ObjectId, ObjectId>,
) -> Result<ObjectId, String> {
    let content = overlay.get_page_content(overlay_page);
    let resources = overlay
        .get_dictionary(overlay_page)
        .ok()
        .and_then(|d| d.get(b"Resources").ok())
        .map(|r| copy_object(overlay, dst, r, map))
        .unwrap_or_else(|| Object::Dictionary(Dictionary::new()));
    let mut dict = Dictionary::new();
    dict.set("Type", Object::Name(b"XObject".to_vec()));
    dict.set("Subtype", Object::Name(b"Form".to_vec()));
    dict.set(
        "BBox",
        vec![
            real(geom.left),
            real(geom.bottom),
            real(geom.left + geom.width),
            real(geom.bottom + geom.height),
        ],
    );
    dict.set(
        "Matrix",
        Object::Array(
            vec![1, 0, 0, 1, 0, 0]
                .into_iter()
                .map(Object::Integer)
                .collect(),
        ),
    );
    dict.set("Resources", resources);
    Ok(dst.add_object(Object::Stream(Stream::new(dict, content))))
}

/// Page-local Resources = inherited entries (same doc) + overlay XObject entry.
fn page_resources_with_xobject(
    doc: &Document,
    page_id: ObjectId,
    name: &[u8],
    form_id: ObjectId,
) -> Result<Dictionary, String> {
    let mut resources = match inherited(doc, page_id, b"Resources") {
        None | Some(Object::Null) => Dictionary::new(),
        Some(Object::Dictionary(d)) => d.clone(),
        Some(Object::Reference(id)) => match doc.get_object(*id) {
            Ok(Object::Dictionary(d)) => d.clone(),
            Ok(other) => {
                return Err(format!(
                    "page /Resources reference {:?} is not a dictionary ({other:?})",
                    id
                ));
            }
            Err(e) => {
                return Err(format!(
                    "cannot resolve page /Resources reference {:?}: {e}",
                    id
                ));
            }
        },
        Some(other) => {
            return Err(format!("page /Resources is not a dictionary ({other:?})"));
        }
    };
    let mut xobjects = match resources.get(b"XObject") {
        Err(_) | Ok(Object::Null) => Dictionary::new(),
        Ok(Object::Dictionary(d)) => d.clone(),
        Ok(Object::Reference(id)) => match doc.get_object(*id) {
            Ok(Object::Dictionary(d)) => d.clone(),
            Ok(other) => {
                return Err(format!(
                    "page /XObject reference {:?} is not a dictionary ({other:?})",
                    id
                ));
            }
            Err(e) => {
                return Err(format!(
                    "cannot resolve page /XObject reference {:?}: {e}",
                    id
                ));
            }
        },
        Ok(other) => {
            return Err(format!("page /XObject is not a dictionary ({other:?})"));
        }
    };
    xobjects.set(name, Object::Reference(form_id));
    resources.set("XObject", Object::Dictionary(xobjects));
    Ok(resources)
}

fn pages_root(doc: &Document) -> Result<ObjectId, String> {
    doc.catalog()
        .map_err(|e| format!("missing catalog: {e}"))?
        .get(b"Pages")
        .and_then(Object::as_reference)
        .map_err(|_| "catalog has no /Pages".to_string())
}

/// Compose translated PDF purely in memory and return raw PDF bytes.
pub fn compose_pdf_to_bytes(
    source_pdf: &Path,
    layout: &LayoutSkeleton,
    typeset: &TypesetResult,
    typography: &Typography,
) -> Result<Vec<u8>, String> {
    if !source_pdf.is_file() {
        return Err(format!("source PDF not found: {}", source_pdf.display()));
    }
    let bytes = std::fs::read(source_pdf)
        .map_err(|e| format!("cannot read {}: {e}", source_pdf.display()))?;
    let mut doc = Document::load_mem(&bytes)
        .or_else(|_| Document::load_mem_with_options(&bytes, lopdf::LoadOptions::with_password("")))
        .map_err(|e| {
            let msg = e.to_string();
            let lower = msg.to_ascii_lowercase();
            if lower.contains("encrypt") || lower.contains("password") || lower.contains("decrypt")
            {
                "encrypted PDF requires a password".to_string()
            } else {
                format!("cannot parse {}: {msg}", source_pdf.display())
            }
        })?;
    if doc.is_encrypted() {
        doc.decrypt("")
            .map_err(|_| "encrypted PDF requires a password".to_string())?;
    }

    let src_pages = doc.get_pages();
    let layout_pages = layout.page_count();
    if layout_pages != 0 && layout_pages as usize != src_pages.len() {
        return Err(format!(
            "PDF page count ({}) does not match bundle layout ({layout_pages})",
            src_pages.len()
        ));
    }
    let source_count = src_pages.len() as u32;

    let mut total_pages = source_count.max(layout_pages);
    for line in &typeset.lines {
        total_pages = total_pages.max(line.page);
    }
    for p in &typeset.extension_pages {
        total_pages = total_pages.max(*p);
    }

    // Geometry: source pages from the PDF, overflow pages unrotated.
    let mut geoms: BTreeMap<u32, PageGeometry> = BTreeMap::new();
    for (page_no, page_id) in &src_pages {
        geoms.insert(*page_no, page_geometry(&doc, *page_id)?);
    }
    for page_no in (source_count + 1)..=total_pages {
        let (w, h) = layout
            .page_sizes
            .get(&page_no)
            .copied()
            .or_else(|| layout.page_sizes.get(&1).copied())
            .unwrap_or(DEFAULT_PAGE);
        geoms.insert(
            page_no,
            PageGeometry {
                width: w,
                height: h,
                rotation: 0,
                left: 0.0,
                bottom: 0.0,
            },
        );
    }

    // 1) Strip translated source text. Only erase blocks whose unit actually
    // produced typeset overlay lines (when `rendered_block_ids` is populated),
    // preventing blank white holes on cache-miss or skipped units.
    let filter_by_rendered = !typeset.rendered_block_ids.is_empty();
    let mut erase: BTreeMap<u32, Vec<(Rect, bool)>> = BTreeMap::new();
    for block in &layout.blocks {
        let should_erase = if filter_by_rendered {
            typeset.rendered_block_ids.contains(&block.block_id)
        } else {
            is_translatable(block)
        };
        if should_erase {
            let is_table_cell = block.role == "table_cell";
            let erase_rect = if is_table_cell {
                // Keep table_cell erase strictly inside its own cell bounds so
                // adjacent table rows and numeric columns are never grazed.
                block.rect
            } else {
                block.rect.expand(1.5)
            };
            erase
                .entry(block.page)
                .or_default()
                .push((erase_rect, is_table_cell));
        }
    }
    for (page_no, page_id) in &src_pages {
        let geom = geoms[page_no];
        let rects: Vec<EraseRect> = erase
            .get(page_no)
            .map(|rs| {
                rs.iter()
                    .map(|(r, is_table_cell)| EraseRect {
                        bbox: map_layout_rect(r, &geom),
                        is_table_cell: *is_table_cell,
                    })
                    .collect()
            })
            .unwrap_or_default();
        strip_page_text(&mut doc, *page_no, *page_id, &rects)?;
    }

    // 2) Transparent overlay.
    let overlay_bytes = build_overlay(total_pages, &geoms, typeset, typography)?;
    let overlay = Document::load_mem(&overlay_bytes)
        .map_err(|e| format!("cannot parse generated overlay: {e}"))?;
    let overlay_pages = overlay.get_pages();

    // 3) Merge overlay pages as Form XObjects; append extension pages.
    let mut copy_map: HashMap<ObjectId, ObjectId> = HashMap::new();
    let pages_id = pages_root(&doc)?;
    let mut new_kids: Vec<Object> = Vec::new();
    for page_no in 1..=total_pages {
        let Some(overlay_page) = overlay_pages.get(&page_no) else {
            continue;
        };
        let geom = geoms[&page_no];
        let form_id = overlay_as_form(&overlay, *overlay_page, &mut doc, &geom, &mut copy_map)?;
        let form_name = format!("PFOverlay{page_no}");
        let do_content = format!("q /{form_name} Do Q\n").into_bytes();
        if let Some(src_page_id) = src_pages.get(&page_no) {
            let resources =
                page_resources_with_xobject(&doc, *src_page_id, form_name.as_bytes(), form_id)?;
            let page = doc
                .get_object_mut(*src_page_id)
                .and_then(Object::as_dict_mut)
                .map_err(|e| format!("page {page_no}: cannot update /Resources: {e}"))?;
            page.set("Resources", Object::Dictionary(resources));
            doc.add_page_contents(*src_page_id, do_content)
                .map_err(|e| format!("cannot append overlay to page {page_no}: {e}"))?;
        } else {
            let content_id =
                doc.add_object(Object::Stream(Stream::new(Dictionary::new(), do_content)));
            let mut xobjects = Dictionary::new();
            xobjects.set(form_name.as_bytes(), Object::Reference(form_id));
            let mut resources = Dictionary::new();
            resources.set("XObject", Object::Dictionary(xobjects));
            let mut page = Dictionary::new();
            page.set("Type", Object::Name(b"Page".to_vec()));
            page.set("Parent", Object::Reference(pages_id));
            page.set(
                "MediaBox",
                vec![
                    real(geom.left),
                    real(geom.bottom),
                    real(geom.left + geom.width),
                    real(geom.bottom + geom.height),
                ],
            );
            page.set("Resources", Object::Dictionary(resources));
            page.set("Contents", Object::Reference(content_id));
            let page_id = doc.add_object(Object::Dictionary(page));
            new_kids.push(Object::Reference(page_id));
        }
    }
    if !new_kids.is_empty() {
        let pages = doc
            .get_object_mut(pages_id)
            .and_then(Object::as_dict_mut)
            .map_err(|e| format!("cannot update page tree: {e}"))?;
        let mut kids = match pages.get(b"Kids") {
            Ok(Object::Array(a)) => a.clone(),
            _ => Vec::new(),
        };
        kids.extend(new_kids);
        pages.set("Kids", Object::Array(kids));
        pages.set("Count", Object::Integer(total_pages as i64));
    }

    let mut out = Vec::new();
    doc.save_to(&mut out)
        .map_err(|e| format!("cannot serialize composed PDF: {e}"))?;
    Ok(out)
}

/// Public entry point (see crate pipeline).
pub fn compose_pdf(
    source_pdf: &Path,
    output_pdf: &Path,
    layout: &LayoutSkeleton,
    typeset: &TypesetResult,
    typography: &Typography,
) -> Result<PathBuf, String> {
    let bytes = compose_pdf_to_bytes(source_pdf, layout, typeset, typography)?;
    if let Some(parent) = output_pdf.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
    }
    std::fs::write(output_pdf, &bytes)
        .map_err(|e| format!("cannot write {}: {e}", output_pdf.display()))?;
    Ok(output_pdf.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geom(rotation: i32) -> PageGeometry {
        PageGeometry {
            width: 600.0,
            height: 800.0,
            rotation,
            left: 10.0,
            bottom: 20.0,
        }
    }

    #[test]
    fn rotation_mapping() {
        // 0°: top-left layout origin -> top-left of user space (y flipped).
        assert_eq!(map_layout_point(0.0, 0.0, &geom(0)), (10.0, 820.0));
        assert_eq!(map_layout_point(100.0, 50.0, &geom(0)), (110.0, 770.0));
        // 90°: (x, y_tl) -> (left + y, bottom + x)
        assert_eq!(map_layout_point(100.0, 50.0, &geom(90)), (60.0, 120.0));
        // 180°
        assert_eq!(map_layout_point(100.0, 50.0, &geom(180)), (510.0, 70.0));
        // 270°
        assert_eq!(map_layout_point(100.0, 50.0, &geom(270)), (560.0, 720.0));
    }

    #[test]
    fn rect_mapping_normalises() {
        let r = Rect::new(100.0, 50.0, 200.0, 90.0);
        assert_eq!(map_layout_rect(&r, &geom(180)), [410.0, 70.0, 510.0, 110.0]);
    }

    #[test]
    fn char_weights() {
        assert_eq!(char_weight(' '), 0.30);
        assert_eq!(char_weight('中'), 1.0);
        assert_eq!(char_weight('A'), 0.62);
        assert_eq!(char_weight('a'), 0.50);
    }

    fn op(operator: &str, operands: Vec<Object>) -> Operation {
        Operation::new(operator, operands)
    }

    fn er(bbox: [f64; 4], is_table_cell: bool) -> EraseRect {
        EraseRect {
            bbox,
            is_table_cell,
        }
    }

    #[test]
    fn strip_removes_intersecting_show_only() {
        let ops = vec![
            op("BT", vec![]),
            op(
                "Tf",
                vec![Object::Name(b"F1".to_vec()), Object::Integer(12)],
            ),
            op(
                "Tm",
                vec![
                    Object::Integer(1),
                    Object::Integer(0),
                    Object::Integer(0),
                    Object::Integer(1),
                    Object::Integer(100),
                    Object::Integer(700),
                ],
            ),
            op(
                "Tj",
                vec![Object::String(
                    b"Hello".to_vec(),
                    lopdf::StringFormat::Literal,
                )],
            ),
            op(
                "Tm",
                vec![
                    Object::Integer(1),
                    Object::Integer(0),
                    Object::Integer(0),
                    Object::Integer(1),
                    Object::Integer(100),
                    Object::Integer(100),
                ],
            ),
            op(
                "Tj",
                vec![Object::String(
                    b"Keep".to_vec(),
                    lopdf::StringFormat::Literal,
                )],
            ),
            op("ET", vec![]),
        ];
        let rects = [er([90.0, 690.0, 200.0, 720.0], false)];
        let (kept, removed) = strip_operations(ops, &rects);
        assert_eq!(removed, 1);
        let shown: Vec<String> = kept
            .iter()
            .filter(|o| o.operator == "Tj")
            .map(|o| operand_text(&o.operands[0]))
            .collect();
        assert_eq!(shown, vec!["Keep".to_string()]);
    }

    #[test]
    fn strip_quote_replaced_by_line_break() {
        let mut ops = vec![
            op("BT", vec![]),
            op(
                "Tf",
                vec![Object::Name(b"F1".to_vec()), Object::Integer(10)],
            ),
            op("TL", vec![Object::Integer(14)]),
        ];
        ops.push(op(
            "Tm",
            vec![
                Object::Integer(1),
                Object::Integer(0),
                Object::Integer(0),
                Object::Integer(1),
                Object::Integer(50),
                Object::Integer(50),
            ],
        ));
        ops.push(op(
            "'",
            vec![Object::String(
                b"Gone".to_vec(),
                lopdf::StringFormat::Literal,
            )],
        ));
        ops.push(op("ET", vec![]));
        let (kept, removed) = strip_operations(ops, &[er([0.0, 0.0, 200.0, 100.0], false)]);
        assert_eq!(removed, 1);
        assert!(kept.iter().any(|o| o.operator == "T*"));
        assert!(!kept.iter().any(|o| o.operator == "'"));
    }

    #[test]
    fn strip_handles_tj_kerning_and_q_state_restore() {
        let ops = vec![
            op("BT", vec![]),
            op(
                "Tf",
                vec![Object::Name(b"F1".to_vec()), Object::Integer(10)],
            ),
            op("q", vec![]),
            op(
                "Tf",
                vec![Object::Name(b"F2".to_vec()), Object::Integer(20)],
            ),
            op(
                "Tm",
                vec![
                    Object::Integer(1),
                    Object::Integer(0),
                    Object::Integer(0),
                    Object::Integer(1),
                    Object::Integer(50),
                    Object::Integer(500),
                ],
            ),
            op("Q", vec![]),
            op(
                "Tm",
                vec![
                    Object::Integer(1),
                    Object::Integer(0),
                    Object::Integer(0),
                    Object::Integer(1),
                    Object::Integer(100),
                    Object::Integer(700),
                ],
            ),
            // Negative kerning pushes advance right by +5000/1000 * 10 = +50pt.
            op(
                "TJ",
                vec![Object::Array(vec![
                    Object::String(b"A".to_vec(), lopdf::StringFormat::Literal),
                    Object::Integer(-5000),
                    Object::String(b"B".to_vec(), lopdf::StringFormat::Literal),
                ])],
            ),
            op("ET", vec![]),
        ];
        // Hit box at x=[150, 170] only intersects after the -5000 TJ kern shift!
        let (_, removed) = strip_operations(ops, &[er([150.0, 695.0, 170.0, 715.0], false)]);
        assert_eq!(removed, 1);
    }

    #[test]
    fn page_geometry_intersects_cropbox() {
        let mut doc = Document::new();
        let mut page = Dictionary::new();
        page.set("Type", Object::Name(b"Page".to_vec()));
        page.set(
            "MediaBox",
            vec![
                Object::Integer(0),
                Object::Integer(0),
                Object::Integer(600),
                Object::Integer(800),
            ],
        );
        page.set(
            "CropBox",
            vec![
                Object::Integer(50),
                Object::Integer(60),
                Object::Integer(550),
                Object::Integer(760),
            ],
        );
        let page_id = doc.add_object(Object::Dictionary(page));
        let g = page_geometry(&doc, page_id).unwrap();
        assert_eq!(g.left, 50.0);
        assert_eq!(g.bottom, 60.0);
        assert_eq!(g.width, 500.0);
        assert_eq!(g.height, 700.0);
    }

    #[test]
    fn page_resources_rejects_non_dict_resources() {
        let mut doc = Document::new();
        let mut page = Dictionary::new();
        page.set("Type", Object::Name(b"Page".to_vec()));
        page.set("Resources", Object::Integer(42));
        let page_id = doc.add_object(Object::Dictionary(page));
        let form_id = doc.add_object(Object::Null);
        assert!(page_resources_with_xobject(&doc, page_id, b"PFOverlay1", form_id).is_err());
    }

    #[test]
    fn strip_table_row_does_not_graze_adjacent_rows_or_numeric_columns() {
        let ops = vec![
            op("BT", vec![]),
            op("Tf", vec![Object::Name(b"F1".to_vec()), Object::Integer(9)]),
            // Row 1 label inside erase rect [70, 660, 205, 670]
            op(
                "Tm",
                vec![
                    Object::Integer(1),
                    Object::Integer(0),
                    Object::Integer(0),
                    Object::Integer(1),
                    Object::Integer(72),
                    Object::Integer(661),
                ],
            ),
            op(
                "Tj",
                vec![Object::String(
                    b"Age".to_vec(),
                    lopdf::StringFormat::Literal,
                )],
            ),
            // Same row, numeric column jumped right to x=212 (must NOT be erased!)
            op("Td", vec![Object::Integer(140), Object::Integer(0)]),
            op(
                "Tj",
                vec![Object::String(
                    b"1.03 (1.00, 1.07)".to_vec(),
                    lopdf::StringFormat::Literal,
                )],
            ),
            // Next row directly below at y=650..659 (top is 659 vs rect bottom 660 — must NOT be grazed!)
            op(
                "Tm",
                vec![
                    Object::Integer(1),
                    Object::Integer(0),
                    Object::Integer(0),
                    Object::Integer(1),
                    Object::Integer(72),
                    Object::Integer(650),
                ],
            ),
            op(
                "Tj",
                vec![Object::String(
                    b"AST (IU/L)*".to_vec(),
                    lopdf::StringFormat::Literal,
                )],
            ),
            op("ET", vec![]),
        ];
        let (kept, removed) = strip_operations(ops, &[er([70.0, 660.0, 205.0, 670.0], true)]);
        assert_eq!(removed, 1);
        let kept_text: Vec<String> = kept
            .iter()
            .filter(|o| o.operator == "Tj")
            .map(|o| operand_text(&o.operands[0]))
            .collect();
        assert_eq!(kept_text, vec!["1.03 (1.00, 1.07)", "AST (IU/L)*"]);
    }

    #[test]
    fn strip_single_line_heading_does_not_leave_trailing_number_or_paren() {
        let ops = vec![
            op("BT", vec![]),
            op(
                "Tf",
                vec![Object::Name(b"F1".to_vec()), Object::Integer(10)],
            ),
            op(
                "Tm",
                vec![
                    Object::Integer(1),
                    Object::Integer(0),
                    Object::Integer(0),
                    Object::Integer(1),
                    Object::Integer(166),
                    Object::Integer(500),
                ],
            ),
            op(
                "Tj",
                vec![Object::String(
                    b"3.3. Multivariate Analyses (Table".to_vec(),
                    lopdf::StringFormat::Literal,
                )],
            ),
            op(
                "Tj",
                vec![Object::String(b" 5".to_vec(), lopdf::StringFormat::Literal)],
            ),
            op(
                "Tj",
                vec![Object::String(b")".to_vec(), lopdf::StringFormat::Literal)],
            ),
            op("ET", vec![]),
        ];
        // Single-line heading height <= 14pt is NOT a table cell; trailing ` 5` and `)` must be erased.
        let (kept, removed) = strip_operations(ops, &[er([165.0, 498.5, 313.0, 511.5], false)]);
        assert_eq!(removed, 3);
        assert!(!kept.iter().any(|o| o.operator == "Tj"));
    }
}
