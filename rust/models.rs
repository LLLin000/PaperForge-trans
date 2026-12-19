//! Core geometry and layout models for the Rust translation core.

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

pub const SCHEMA_VERSION: &str = "0.1.0";

pub const BODY_ROLES: &[&str] = &[
    "body_paragraph",
    "abstract_body",
    "callout_box",
    "backmatter_body",
    "footnote",
];
pub const HEADING_ROLES: &[&str] = &[
    "paper_title",
    "abstract_heading",
    "section_heading",
    "subsection_heading",
    "sub_subsection_heading",
    "frontmatter_heading",
    "reference_heading",
    "backmatter_heading",
];
pub const CAPTION_ROLES: &[&str] = &["figure_caption", "table_caption"];
pub const TRANSLATE_ROLES: &[&str] = &[
    "body_paragraph",
    "abstract_body",
    "callout_box",
    "backmatter_body",
    "footnote",
    "paper_title",
    "abstract_heading",
    "section_heading",
    "subsection_heading",
    "sub_subsection_heading",
    "frontmatter_heading",
    "reference_heading",
    "backmatter_heading",
    "figure_caption",
    "table_caption",
];
pub const FORMULA_ROLES: &[&str] = &[
    "formula",
    "equation",
    "display_equation",
    "math_block",
    "math",
];
pub const FLOAT_ROLES: &[&str] = &[
    "figure_asset",
    "table_asset",
    "formula",
    "equation",
    "display_equation",
    "math_block",
    "math",
];
pub const CHROME_ROLES: &[&str] = &[
    "noise",
    "page_header",
    "page_footer",
    "watermark",
    "frontmatter_noise",
    "figure_inner_text",
    "reference_item",
];

pub fn role_in(role: &str, roles: &[&str]) -> bool {
    roles.iter().any(|candidate| *candidate == role)
}

pub fn is_translatable(block: &Block) -> bool {
    if !role_in(&block.role, TRANSLATE_ROLES) || block.text.trim().is_empty() {
        return false;
    }
    if block.zone.eq_ignore_ascii_case("FRONTMATTER") {
        if role_in(&block.role, HEADING_ROLES) || role_in(&block.role, CAPTION_ROLES) {
            return true;
        }
        if matches!(block.role.as_str(), "abstract_body" | "footnote") {
            return true;
        }
        if block.role == "body_paragraph" && block.text.trim().chars().count() >= 120 {
            if [
                "✉",
                "@",
                "doi.org",
                "Received",
                "Accepted",
                "Published online",
            ]
            .iter()
            .any(|marker| block.text.contains(marker))
            {
                return false;
            }
            return true;
        }
        return false;
    }
    true
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct Rect {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

impl Rect {
    pub fn new(x0: f64, y0: f64, x1: f64, y1: f64) -> Self {
        Self { x0, y0, x1, y1 }
    }

    pub fn width(&self) -> f64 {
        (self.x1 - self.x0).max(0.0)
    }

    pub fn height(&self) -> f64 {
        (self.y1 - self.y0).max(0.0)
    }

    pub fn center_x(&self) -> f64 {
        (self.x0 + self.x1) / 2.0
    }

    pub fn center_y(&self) -> f64 {
        (self.y0 + self.y1) / 2.0
    }

    pub fn expand(&self, pad: f64) -> Rect {
        Rect::new(self.x0 - pad, self.y0 - pad, self.x1 + pad, self.y1 + pad)
    }

    pub fn union(&self, other: &Rect) -> Rect {
        Rect::new(
            self.x0.min(other.x0),
            self.y0.min(other.y0),
            self.x1.max(other.x1),
            self.y1.max(other.y1),
        )
    }

    pub fn intersection(&self, other: &Rect) -> Option<Rect> {
        let x0 = self.x0.max(other.x0);
        let y0 = self.y0.max(other.y0);
        let x1 = self.x1.min(other.x1);
        let y1 = self.y1.min(other.y1);
        if x1 <= x0 || y1 <= y0 {
            None
        } else {
            Some(Rect::new(x0, y0, x1, y1))
        }
    }

    pub fn horizontal_overlap(&self, other: &Rect) -> f64 {
        (self.x1.min(other.x1) - self.x0.max(other.x0)).max(0.0)
    }

    pub fn vertical_overlap(&self, other: &Rect) -> f64 {
        (self.y1.min(other.y1) - self.y0.max(other.y0)).max(0.0)
    }

    pub fn to_list(&self) -> [f64; 4] {
        [self.x0, self.y0, self.x1, self.y1]
    }

    pub fn from_slice(values: &[f64]) -> Option<Rect> {
        if values.len() < 4 {
            return None;
        }
        Some(Rect::new(values[0], values[1], values[2], values[3]))
    }

    pub fn from_union(rects: &[Rect]) -> Rect {
        if rects.is_empty() {
            return Rect::default();
        }
        let mut out = rects[0];
        for rect in &rects[1..] {
            out = out.union(rect);
        }
        out
    }
}

#[derive(Clone, Debug, Default)]
pub struct Block {
    pub block_id: String,
    pub page: u32,
    pub role: String,
    pub text: String,
    pub rect: Rect,
    pub reading_order: i64,
    pub heading_level: Option<u32>,
    pub font_size: f64,
    pub zone: String,
    pub has_evidence_spans: bool,
    pub owner_id: String,
    pub caption_label: String,
    pub section_context: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FloatRegion {
    pub float_id: String,
    pub kind: String,
    pub page: u32,
    pub rect: Rect,
    pub label: String,
}

impl FloatRegion {
    pub fn to_json(&self) -> Value {
        json!({
            "float_id": self.float_id,
            "kind": self.kind,
            "page": self.page,
            "bbox": self.rect.to_list(),
            "label": self.label,
        })
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Frame {
    pub frame_id: String,
    pub page: u32,
    pub column: i32,
    pub rect: Rect,
    pub order: i64,
    pub block_ids: Vec<String>,
}

impl Frame {
    pub fn to_json(&self) -> Value {
        json!({
            "frame_id": self.frame_id,
            "page": self.page,
            "column": self.column,
            "bbox": self.rect.to_list(),
            "order": self.order,
            "block_ids": self.block_ids,
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct LayoutSkeleton {
    pub doc_id: String,
    pub page_sizes: BTreeMap<u32, (f64, f64)>,
    pub blocks: Vec<Block>,
    pub floats: Vec<FloatRegion>,
    pub frames: Vec<Frame>,
    pub column_counts: BTreeMap<u32, u32>,
    pub column_bands: BTreeMap<u32, Vec<(f64, f64)>>,
    pub template_columns: Vec<(f64, f64)>,
    pub template_top: f64,
    pub template_bottom: f64,
    pub warnings: Vec<String>,
}

impl LayoutSkeleton {
    pub fn page_count(&self) -> u32 {
        self.page_sizes.keys().copied().max().unwrap_or(0)
    }

    pub fn to_json(&self) -> Value {
        let page_sizes: Map<String, Value> = self
            .page_sizes
            .iter()
            .map(|(page, (w, h))| (page.to_string(), json!([w, h])))
            .collect();
        let column_counts: Map<String, Value> = self
            .column_counts
            .iter()
            .map(|(page, count)| (page.to_string(), json!(count)))
            .collect();
        let column_bands: Map<String, Value> = self
            .column_bands
            .iter()
            .map(|(page, bands)| {
                (
                    page.to_string(),
                    Value::Array(bands.iter().map(|(x0, x1)| json!([x0, x1])).collect()),
                )
            })
            .collect();
        let blocks: Vec<Value> = self
            .blocks
            .iter()
            .map(|block| {
                let mut object = Map::new();
                object.insert("block_id".into(), json!(block.block_id));
                object.insert("page".into(), json!(block.page));
                object.insert("role".into(), json!(block.role));
                object.insert("text".into(), json!(block.text));
                object.insert("bbox".into(), json!(block.rect.to_list()));
                object.insert("reading_order".into(), json!(block.reading_order));
                object.insert("heading_level".into(), json!(block.heading_level));
                object.insert("font_size".into(), json!(block.font_size));
                object.insert("has_evidence_spans".into(), json!(block.has_evidence_spans));
                object.insert("owner_id".into(), json!(block.owner_id));
                if !block.caption_label.is_empty() {
                    object.insert("caption_label".into(), json!(block.caption_label));
                }
                if !block.section_context.is_empty() {
                    object.insert("section_context".into(), json!(block.section_context));
                }
                Value::Object(object)
            })
            .collect();
        json!({
            "schema_version": SCHEMA_VERSION,
            "doc_id": self.doc_id,
            "page_count": self.page_count(),
            "page_sizes": page_sizes,
            "column_counts": column_counts,
            "column_bands": column_bands,
            "template": {
                "columns": self.template_columns.iter().map(|(x0, x1)| json!([x0, x1])).collect::<Vec<_>>(),
                "top": self.template_top,
                "bottom": self.template_bottom,
            },
            "frames": self.frames.iter().map(Frame::to_json).collect::<Vec<_>>(),
            "floats": self.floats.iter().map(FloatRegion::to_json).collect::<Vec<_>>(),
            "blocks": blocks,
            "warnings": self.warnings,
        })
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TranslationUnit {
    pub unit_id: String,
    pub kind: String,
    pub role: String,
    pub text: String,
    pub block_ids: Vec<String>,
    pub font_size: f64,
    pub heading_level: Option<u32>,
    pub target_text: String,
    pub context: String,
    pub owner_id: String,
    pub caption_label: String,
}

impl TranslationUnit {
    pub fn to_json(&self) -> Value {
        let mut object = Map::new();
        object.insert("unit_id".into(), json!(self.unit_id));
        object.insert("kind".into(), json!(self.kind));
        object.insert("role".into(), json!(self.role));
        object.insert("block_ids".into(), json!(self.block_ids));
        object.insert("font_size".into(), json!(self.font_size));
        object.insert("heading_level".into(), json!(self.heading_level));
        object.insert("source_text".into(), json!(self.text));
        object.insert("target_text".into(), json!(self.target_text));
        object.insert("context".into(), json!(self.context));
        object.insert("owner_id".into(), json!(self.owner_id));
        if !self.caption_label.is_empty() {
            object.insert("caption_label".into(), json!(self.caption_label));
        }
        Value::Object(object)
    }
}

/// Ordered set of unique block IDs, used by the ownership/translating logic.
pub fn unique_strings(values: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for value in values {
        if seen.insert(value.clone()) {
            out.push(value.clone());
        }
    }
    out
}
