//! Build layout frames directly from PaperForge-ocr block slots.
//! Port of `src/paperforge_trans/layout.py`.

use crate::bundle::LoadedBundle;
use crate::models::{role_in, Block, Frame, LayoutSkeleton, Rect, BODY_ROLES};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

const ANCHOR_ROLES: &[&str] = &[
    "paper_title",
    "abstract_heading",
    "abstract_body",
    "figure_caption",
    "table_caption",
    "footnote",
];
const DEFAULT_PAGE: (f64, f64) = (595.276, 790.866);

fn new_footnote_re() -> &'static regex::Regex {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"^\s*(?:\$\s*\^\s*(?:\{[^}]*\}|[*∗†‡\d])\s*\$|[†‡*∗]|<sup>)").unwrap()
    });
    &RE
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

pub fn build_layout(bundle: &LoadedBundle) -> LayoutSkeleton {
    let page_sizes = bundle.page_sizes.clone();
    let page_count = page_sizes.keys().copied().max().unwrap_or(0);
    let mut body_by_page: BTreeMap<u32, Vec<Block>> =
        (1..=page_count).map(|p| (p, Vec::new())).collect();
    for block in &bundle.blocks {
        if body_by_page.contains_key(&block.page) && role_in(&block.role, BODY_ROLES) {
            body_by_page
                .get_mut(&block.page)
                .unwrap()
                .push(block.clone());
        }
    }

    let mut translated: Vec<Block> = bundle
        .blocks
        .iter()
        .filter(|b| crate::models::is_translatable(b))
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

    // Footnote blocks form anchor regions per column/band, not one full-width
    // union: two-column papers can have footnotes in both columns.
    let mut footnote_groups: Vec<Vec<Block>> = Vec::new();
    let mut footnote_group_by_id: HashMap<String, usize> = HashMap::new();
    for block in &translated {
        if block.role != "footnote" {
            continue;
        }
        let starts_new = new_footnote_re().is_match(&block.text);
        let mut matched: Option<usize> = None;
        for (index, group) in footnote_groups.iter().enumerate() {
            if starts_new || group[0].page != block.page {
                continue;
            }
            let union = Rect::from_union(&group.iter().map(|b| b.rect).collect::<Vec<_>>());
            if union.horizontal_overlap(&block.rect) > 1.0 {
                matched = Some(index);
                break;
            }
        }
        let idx = match matched {
            Some(i) => {
                footnote_groups[i].push(block.clone());
                i
            }
            None => {
                footnote_groups.push(vec![block.clone()]);
                footnote_groups.len() - 1
            }
        };
        footnote_group_by_id.insert(block.block_id.clone(), idx);
    }

    let mut grouped: Vec<Vec<Block>> = Vec::new();
    let mut emitted_footnotes: HashSet<usize> = HashSet::new();
    for block in &translated {
        if block.role == "footnote" {
            let gi = footnote_group_by_id[&block.block_id];
            if emitted_footnotes.contains(&gi) {
                continue;
            }
            emitted_footnotes.insert(gi);
            grouped.push(footnote_groups[gi].clone());
        } else {
            grouped.push(vec![block.clone()]);
        }
    }

    let mut all_by_page: HashMap<u32, Vec<Block>> = HashMap::new();
    for block in &bundle.blocks {
        all_by_page
            .entry(block.page)
            .or_default()
            .push(block.clone());
    }

    fn is_rule_barrier(block: &Block) -> bool {
        // Non-translatable chrome/footer/figure/table blocks and footnotes
        // frequently have publisher-drawn vector horizontal rules sitting in
        // the whitespace directly above `block.rect.y0`.
        !crate::models::is_translatable(block) || block.role == "footnote"
    }

    fn slot_rect(
        group: &[Block],
        page_h: f64,
        margin: f64,
        all_by_page: &HashMap<u32, Vec<Block>>,
    ) -> Rect {
        let base = Rect::from_union(&group.iter().map(|b| b.rect).collect::<Vec<_>>());
        let group_ids: HashSet<&str> = group.iter().map(|b| b.block_id.as_str()).collect();
        let mut next_block: Option<(f64, bool)> = None;
        if let Some(blocks) = all_by_page.get(&group[0].page) {
            for b in blocks {
                if !group_ids.contains(b.block_id.as_str())
                    && b.rect.horizontal_overlap(&base) > 1.0
                    && b.rect.y0 > base.y0 + 1.0
                    && b.rect.y1 > base.y0 + 1.0
                {
                    let barrier = is_rule_barrier(b);
                    let replace = match next_block {
                        None => true,
                        Some((ny, _)) => b.rect.y0 < ny,
                    };
                    if replace {
                        next_block = Some((b.rect.y0, barrier));
                    }
                }
            }
        }
        let max_bottom = match next_block {
            // Next block is another translatable prose/heading/abstract block:
            // safe to stretch across the inter-paragraph gap.
            Some((ny, false)) => base.y1.max(ny - margin),
            // Next block is a rule-bearing barrier (footnote, footer, copyright,
            // figure, table, unknown chrome) OR there is no block below.
            // Never stretch across the vector rule gap below `base.y1`.
            Some((ny, true)) => {
                let safe_pad = (ny - base.y1 - 10.0).clamp(0.0, 2.0);
                base.y1 + safe_pad
            }
            None => (base.y1 + 2.0).min(page_h * 0.93).max(base.y1),
        };
        Rect::new(base.x0, base.y0, base.x1, max_bottom)
    }

    let mut frames: Vec<Frame> = Vec::new();
    for group in &grouped {
        let block = &group[0];
        let order = frames.len() as i64 + 1;
        let page_h = page_sizes
            .get(&block.page)
            .copied()
            .unwrap_or(DEFAULT_PAGE)
            .1;
        let is_anchor = group.iter().all(|b| role_in(&b.role, ANCHOR_ROLES));
        frames.push(Frame {
            frame_id: format!("f{order:03}_p{}", block.page),
            page: block.page,
            column: if is_anchor { -1 } else { 0 },
            rect: slot_rect(
                group,
                page_h,
                if is_anchor { 4.0 } else { 0.2 },
                &all_by_page,
            ),
            order: group.iter().map(|b| b.reading_order).min().unwrap_or(0),
            block_ids: group.iter().map(|b| b.block_id.clone()).collect(),
        });
    }

    let mut column_counts: BTreeMap<u32, u32> = BTreeMap::new();
    let mut column_bands: BTreeMap<u32, Vec<(f64, f64)>> = BTreeMap::new();
    for page in 1..=page_count {
        column_counts.insert(page, 1);
        let body = &body_by_page[&page];
        let page_w = page_sizes.get(&page).copied().unwrap_or(DEFAULT_PAGE).0;
        column_bands.insert(
            page,
            if !body.is_empty() {
                vec![(
                    body.iter().map(|b| b.rect.x0).fold(f64::INFINITY, f64::min),
                    body.iter()
                        .map(|b| b.rect.x1)
                        .fold(f64::NEG_INFINITY, f64::max),
                )]
            } else {
                vec![(0.07 * page_w, 0.93 * page_w)]
            },
        );
    }

    let body_blocks: Vec<&Block> = body_by_page.values().flat_map(|v| v.iter()).collect();
    let (page_w, page_h) = {
        type PageSizeCount = (usize, u32, (f64, f64));
        let mut counts: HashMap<(i64, i64), PageSizeCount> = HashMap::new();
        for (&p, &(w, h)) in &page_sizes {
            if w > 0.0 && h > 0.0 {
                let key = (w.round() as i64, h.round() as i64);
                counts
                    .entry(key)
                    .and_modify(|(c, min_p, _)| {
                        *c += 1;
                        if p < *min_p {
                            *min_p = p;
                        }
                    })
                    .or_insert((1, p, (w, h)));
            }
        }
        counts
            .into_values()
            .min_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)))
            .map(|(_, _, sz)| sz)
            .unwrap_or(DEFAULT_PAGE)
    };
    let template_columns = if !body_blocks.is_empty() {
        vec![(
            body_blocks
                .iter()
                .map(|b| b.rect.x0)
                .fold(f64::INFINITY, f64::min),
            body_blocks
                .iter()
                .map(|b| b.rect.x1)
                .fold(f64::NEG_INFINITY, f64::max),
        )]
    } else {
        vec![(0.07 * page_w, 0.93 * page_w)]
    };
    let template_top = if !body_blocks.is_empty() {
        let tops: Vec<f64> = body_by_page
            .values()
            .filter(|blocks| !blocks.is_empty())
            .map(|blocks| {
                blocks
                    .iter()
                    .map(|b| b.rect.y0)
                    .fold(f64::INFINITY, f64::min)
            })
            .collect();
        median(tops).unwrap_or(0.06 * page_h)
    } else {
        0.06 * page_h
    };

    LayoutSkeleton {
        doc_id: bundle.doc_id.clone(),
        page_sizes,
        blocks: bundle.blocks.clone(),
        floats: bundle.floats.clone(),
        frames,
        column_counts,
        column_bands,
        template_columns,
        template_top,
        template_bottom: page_h * 0.93,
        warnings: bundle.warnings.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Block;

    fn blk(id: &str, page: u32, role: &str, text: &str, y0: f64, ro: i64) -> Block {
        Block {
            block_id: id.into(),
            page,
            role: role.into(),
            text: text.into(),
            rect: Rect::new(50.0, y0, 250.0, y0 + 20.0),
            reading_order: ro,
            font_size: 10.0,
            ..Default::default()
        }
    }

    #[test]
    fn footnote_grouping_and_anchor_column() {
        // Second footnote has no marker -> joins first footnote's group.
        let bundle = LoadedBundle {
            doc_id: "d".into(),
            page_sizes: [(1, (595.0, 800.0))].into_iter().collect(),
            blocks: vec![
                blk("b1", 1, "body_paragraph", "Body text here.", 100.0, 1),
                blk("f1", 1, "footnote", "* note start", 700.0, 2),
                blk("f2", 1, "footnote", "continued note", 720.0, 3),
            ],
            floats: vec![],
            warnings: vec![],
        };
        let layout = build_layout(&bundle);
        assert_eq!(layout.frames.len(), 2, "{:?}", layout.frames);
        assert_eq!(layout.frames[1].column, -1);
        assert_eq!(
            layout.frames[1].block_ids,
            vec!["f1".to_string(), "f2".to_string()]
        );
        assert_eq!(layout.column_counts[&1], 1);
    }
}
