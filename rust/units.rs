//! Build translation units from the layout skeleton.
//! Port of `src/paperforge_trans/units.py`. Paragraph blocks split by OCR or
//! by column/page breaks are merged before translation so the translator
//! sees whole paragraphs, then re-flowed into frames at typesetting time.

use crate::models::{
    is_translatable, role_in, Block, LayoutSkeleton, Rect, TranslationUnit, CAPTION_ROLES,
    HEADING_ROLES,
};
use std::collections::HashMap;
use std::sync::LazyLock;

fn sentence_end_re() -> &'static regex::Regex {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r#"[.!?。！？]["'”’)\]]*(?:\s*(?:<(?:sup|sub)>[^<]*</(?:sup|sub)>|\$\s*\^[^$]*\$|\[\d+(?:[-–,]\d+)*\]))*$"#,
        )
        .unwrap()
    });
    &RE
}

fn new_footnote_re() -> &'static regex::Regex {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"^\s*(?:\$\s*\^\s*(?:\{[^}]*\}|[*∗†‡\d])\s*\$|[†‡*∗]|<sup>)").unwrap()
    });
    &RE
}

fn unit_kind(role: &str) -> &'static str {
    if role == "paper_title" {
        "title"
    } else if role_in(role, HEADING_ROLES) {
        "heading"
    } else if role_in(role, CAPTION_ROLES) {
        "caption"
    } else if role == "footnote" {
        "footnote"
    } else if role == "table_cell" {
        "table_cell"
    } else {
        "paragraph"
    }
}

fn can_merge(
    prev: &TranslationUnit,
    prev_role: &str,
    role: &str,
    text: &str,
    caption_same_frame: bool,
    same_owner: bool,
) -> bool {
    let stripped = prev.text.trim_end();
    if stripped.is_empty() || text.trim().is_empty() {
        return false;
    }
    if prev.kind == "caption" && role_in(role, CAPTION_ROLES) && role_in(prev_role, CAPTION_ROLES) {
        return (caption_same_frame || same_owner) && !sentence_end_re().is_match(stripped);
    }
    if prev.kind != "paragraph" || role != "body_paragraph" || prev_role != "body_paragraph" {
        return false;
    }
    !sentence_end_re().is_match(stripped)
}

fn merge_text(left: &str, right: &str) -> String {
    let left = left.trim_end();
    let right = right.trim_start();
    if left.is_empty() {
        return right.to_string();
    }
    if right.is_empty() {
        return left.to_string();
    }
    if left.ends_with('-')
        && right
            .chars()
            .next()
            .map(|c| c.is_lowercase())
            .unwrap_or(false)
    {
        let mut s = left[..left.len() - 1].to_string();
        s.push_str(right);
        s
    } else {
        format!("{left} {right}")
    }
}

fn font_or_10(size: f64) -> f64 {
    if size != 0.0 {
        size
    } else {
        10.0
    }
}

pub fn build_units(layout: &LayoutSkeleton) -> Vec<TranslationUnit> {
    let mut translated: Vec<Block> = layout
        .blocks
        .iter()
        .filter(|b| is_translatable(b))
        .cloned()
        .collect();
    translated.sort_by(|a, b| {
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

    let mut block_frame: HashMap<String, String> = HashMap::new();
    for frame in &layout.frames {
        for bid in &frame.block_ids {
            block_frame.insert(bid.clone(), frame.frame_id.clone());
        }
    }
    let block_owner: HashMap<String, String> = translated
        .iter()
        .map(|b| (b.block_id.clone(), b.owner_id.clone()))
        .collect();
    let block_page: HashMap<String, u32> = translated
        .iter()
        .map(|b| (b.block_id.clone(), b.page))
        .collect();
    let block_by_id: HashMap<String, Block> = translated
        .iter()
        .map(|b| (b.block_id.clone(), b.clone()))
        .collect();
    let mut floats_by_page: HashMap<u32, Vec<Rect>> = HashMap::new();
    for flt in &layout.floats {
        if flt.rect.width() > 0.0 && flt.rect.height() > 0.0 {
            floats_by_page.entry(flt.page).or_default().push(flt.rect);
        }
    }
    for b in &layout.blocks {
        if !is_translatable(b) && b.rect.width() > 0.0 && b.rect.height() > 0.0 {
            floats_by_page.entry(b.page).or_default().push(b.rect);
        }
    }

    fn float_between(
        prev: Option<&Block>,
        block: &Block,
        floats_by_page: &HashMap<u32, Vec<Rect>>,
    ) -> bool {
        let Some(prev_block) = prev else { return false };
        if prev_block.page != block.page {
            return false;
        }
        if block.rect.y0 <= prev_block.rect.y1 {
            return false;
        }
        let span = prev_block.rect.union(&block.rect);
        floats_by_page
            .get(&block.page)
            .map(|floats| {
                floats.iter().any(|f| {
                    f.horizontal_overlap(&span) > 1.0
                        && f.y0 >= prev_block.rect.y1 - 1.0
                        && f.y1 <= block.rect.y0 + 1.0
                })
            })
            .unwrap_or(false)
    }

    let mut units: Vec<TranslationUnit> = Vec::new();
    let mut caption_owner_index: HashMap<String, usize> = HashMap::new();
    let mut open_footnote: HashMap<u32, usize> = HashMap::new();

    for block in &translated {
        let kind = unit_kind(&block.role);

        if kind == "footnote" {
            if let Some(&existing_idx) = open_footnote.get(&block.page) {
                // Snapshot everything needed before mutating `units`.
                let (prev_last_id, prev_is_last) = {
                    let prev_unit = &units[existing_idx];
                    (
                        prev_unit.block_ids.last().cloned(),
                        existing_idx + 1 == units.len(),
                    )
                };
                if let Some(prev_last) = &prev_last_id {
                    let prev_block = block_by_id.get(prev_last);
                    let same_frame = block_frame.contains_key(prev_last)
                        && block_frame.get(prev_last) == block_frame.get(&block.block_id);
                    let same_band = prev_block
                        .map(|pb| {
                            block.rect.vertical_overlap(&pb.rect)
                                > 0.35 * block.rect.height().min(pb.rect.height())
                                || (block_page.get(prev_last) == Some(&block.page) && prev_is_last)
                        })
                        .unwrap_or(false);
                    let continuation = !new_footnote_re().is_match(&block.text)
                        && (same_frame
                            || (same_band
                                && !sentence_end_re()
                                    .is_match(units[existing_idx].text.trim_end())));
                    if continuation {
                        let merged = merge_text(&units[existing_idx].text.clone(), &block.text);
                        units[existing_idx].text = merged;
                        units[existing_idx].block_ids.push(block.block_id.clone());
                        continue;
                    }
                }
            }
        }

        if kind == "caption" && !block.owner_id.is_empty() {
            if let Some(&existing_idx) = caption_owner_index.get(&block.owner_id) {
                let target_last = units[existing_idx].block_ids.last().cloned();
                let target_prev = target_last.as_ref().and_then(|id| block_by_id.get(id));
                if !float_between(target_prev, block, &floats_by_page) {
                    let merged = merge_text(&units[existing_idx].text.clone(), &block.text);
                    units[existing_idx].text = merged;
                    units[existing_idx].block_ids.push(block.block_id.clone());
                    let fs = font_or_10(block.font_size);
                    if fs > units[existing_idx].font_size {
                        units[existing_idx].font_size = fs;
                    }
                    if !block.caption_label.is_empty()
                        && units[existing_idx].caption_label.is_empty()
                    {
                        units[existing_idx].caption_label = block.caption_label.clone();
                    }
                    continue;
                }
            }
        }

        if let Some(prev_idx) = units.len().checked_sub(1) {
            // Snapshot prev-block facts, then decide.
            let (prev_last_id, prev_kind, prev_role, prev_text) = {
                let p = &units[prev_idx];
                (
                    p.block_ids.last().cloned(),
                    p.kind.clone(),
                    p.role.clone(),
                    p.text.clone(),
                )
            };
            if let Some(prev_last) = &prev_last_id {
                let prev_block = block_by_id.get(prev_last);
                let has_float_between = float_between(prev_block, block, &floats_by_page);
                let same_caption_frame = block_frame.contains_key(prev_last)
                    && block_frame.get(prev_last) == block_frame.get(&block.block_id);
                let same_owner = !block.owner_id.is_empty()
                    && block.owner_id == *block_owner.get(prev_last).unwrap_or(&String::new());
                // can_merge reads prev.text/kind; build a view via the snapshot.
                let probe = TranslationUnit {
                    kind: prev_kind,
                    text: prev_text,
                    ..Default::default()
                };
                if !has_float_between
                    && can_merge(
                        &probe,
                        &prev_role,
                        &block.role,
                        &block.text,
                        same_caption_frame,
                        same_owner,
                    )
                {
                    let merged = merge_text(&units[prev_idx].text.clone(), &block.text);
                    units[prev_idx].text = merged;
                    units[prev_idx].block_ids.push(block.block_id.clone());
                    continue;
                }
            }
        }

        units.push(TranslationUnit {
            unit_id: format!("u{:04}", units.len() + 1),
            kind: kind.to_string(),
            role: block.role.clone(),
            text: block.text.trim().to_string(),
            block_ids: vec![block.block_id.clone()],
            font_size: font_or_10(block.font_size),
            heading_level: block.heading_level,
            target_text: String::new(),
            context: block.section_context.clone(),
            owner_id: block.owner_id.clone(),
            caption_label: block.caption_label.clone(),
        });
        let idx = units.len() - 1;
        if kind == "caption" && !block.owner_id.is_empty() {
            caption_owner_index.insert(block.owner_id.clone(), idx);
        }
        if kind == "footnote" {
            open_footnote.insert(block.page, idx);
        }
    }
    units
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Rect;

    fn blk(id: &str, role: &str, text: &str, y0: f64, ro: i64, owner: &str) -> Block {
        Block {
            block_id: id.into(),
            page: 1,
            role: role.into(),
            text: text.into(),
            rect: Rect::new(50.0, y0, 250.0, y0 + 20.0),
            reading_order: ro,
            font_size: 10.0,
            owner_id: owner.into(),
            ..Default::default()
        }
    }

    fn layout(blocks: Vec<Block>) -> LayoutSkeleton {
        LayoutSkeleton {
            blocks,
            ..Default::default()
        }
    }

    #[test]
    fn hyphenated_paragraph_blocks_merge() {
        let units = build_units(&layout(vec![
            blk("b1", "body_paragraph", "The segmen-", 100.0, 1, ""),
            blk("b2", "body_paragraph", "tation works", 130.0, 2, ""),
        ]));
        assert_eq!(units.len(), 1);
        assert_eq!(units[0].text, "The segmentation works");
        assert_eq!(units[0].block_ids, vec!["b1".to_string(), "b2".to_string()]);
    }

    #[test]
    fn sentence_end_blocks_merge_and_caption_owner_merge() {
        let units = build_units(&layout(vec![
            blk("b1", "body_paragraph", "First sentence.", 100.0, 1, ""),
            blk("b2", "body_paragraph", "Second sentence", 130.0, 2, ""),
            blk("c1", "figure_caption", "Figure 1: setup", 200.0, 3, "fig1"),
            blk("c2", "figure_caption", "more detail", 230.0, 4, "fig1"),
        ]));
        assert_eq!(
            units.len(),
            3,
            "{:?}",
            units.iter().map(|u| &u.text).collect::<Vec<_>>()
        );
        assert_eq!(units[2].text, "Figure 1: setup more detail");
        assert_eq!(units[2].kind, "caption");
    }

    #[test]
    fn float_between_requires_horizontal_overlap_and_blocks_non_float_obstacles() {
        use crate::models::FloatRegion;

        // Cross-column float in right column must NOT split left-column merge.
        let mut l = layout(vec![
            blk("b1", "body_paragraph", "first half", 100.0, 1, ""),
            blk("b2", "body_paragraph", "second half", 200.0, 2, ""),
        ]);
        l.floats.push(FloatRegion {
            float_id: "fig_right".into(),
            kind: "figure".into(),
            page: 1,
            rect: Rect::new(300.0, 130.0, 500.0, 190.0),
            label: String::new(),
        });
        let units = build_units(&l);
        assert_eq!(units.len(), 1, "cross-column float should not split merge");

        // Same-column float MUST split merge.
        l.floats.push(FloatRegion {
            float_id: "fig_left".into(),
            kind: "figure".into(),
            page: 1,
            rect: Rect::new(60.0, 130.0, 240.0, 190.0),
            label: String::new(),
        });
        let units = build_units(&l);
        assert_eq!(units.len(), 2, "same-column float should split merge");

        // Non-float, non-translatable obstacle in same column MUST split merge.
        let mut obs = blk("obs1", "unknown", "Sidebar content", 130.0, 99, "");
        obs.rect = Rect::new(60.0, 130.0, 240.0, 190.0);
        let l_obs = layout(vec![
            blk("b1", "body_paragraph", "first half", 100.0, 1, ""),
            obs,
            blk("b2", "body_paragraph", "second half", 200.0, 2, ""),
        ]);
        let units = build_units(&l_obs);
        assert_eq!(units.len(), 2, "non-float obstacle should split merge");
    }
}
