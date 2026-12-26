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
    "callout_box",
    "figure_caption",
    "table_caption",
    "table_cell",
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

fn percentile(mut xs: Vec<f64>, p: f64) -> Option<f64> {
    if xs.is_empty() {
        return None;
    }
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let idx = (((xs.len() - 1) as f64) * p.clamp(0.0, 1.0)).round() as usize;
    Some(xs[idx.min(xs.len() - 1)])
}

fn detect_two_col_pair(narrow: &[&Block], page_w: f64) -> Option<Vec<(f64, f64)>> {
    let mid = 0.50 * page_w;
    let left: Vec<&Block> = narrow
        .iter()
        .copied()
        .filter(|b| b.rect.center_x() < mid && b.rect.x1 <= 0.58 * page_w)
        .collect();
    let right: Vec<&Block> = narrow
        .iter()
        .copied()
        .filter(|b| b.rect.center_x() >= mid && b.rect.x0 >= 0.42 * page_w)
        .collect();
    if !left.is_empty() && !right.is_empty() {
        let left_chars: usize = left.iter().map(|b| b.text.trim().chars().count()).sum();
        let right_chars: usize = right.iter().map(|b| b.text.trim().chars().count()).sum();
        let left_x0 = left.iter().map(|b| b.rect.x0).fold(f64::INFINITY, f64::min);
        // Use 85th/15th percentiles so a single stray OCR fragment straddling the
        // center gutter never collapses a real 2-column page into 1 column.
        let left_x1 =
            percentile(left.iter().map(|b| b.rect.x1).collect(), 0.85).unwrap_or(0.48 * page_w);
        let right_x0 =
            percentile(right.iter().map(|b| b.rect.x0).collect(), 0.15).unwrap_or(0.52 * page_w);
        let right_x1 = right
            .iter()
            .map(|b| b.rect.x1)
            .fold(f64::NEG_INFINITY, f64::max);
        if left_x1 <= right_x0 + 8.0
            && (left.len() + right.len() >= 3 || (left_chars >= 40 && right_chars >= 40))
        {
            return Some(vec![(left_x0, left_x1), (right_x0, right_x1)]);
        }
    }
    None
}

fn detect_page_columns(blocks: &[Block], page_w: f64) -> Vec<(f64, f64)> {
    let narrow: Vec<&Block> = blocks
        .iter()
        .filter(|b| {
            crate::models::is_translatable(b)
                && !matches!(
                    b.role.as_str(),
                    "table_cell" | "paper_title" | "abstract_body" | "abstract_heading"
                )
                && b.rect.width() >= 0.12 * page_w
                && b.rect.width() <= 0.56 * page_w
        })
        .collect();
    if let Some(bands) = detect_two_col_pair(&narrow, page_w) {
        return bands;
    }
    // Secondary pass for Page-1 2-column layouts (e.g. Advanced Materials / Wiley / RSNA)
    // where a narrow shaded abstract box occupies one column beside the opposite body column.
    let narrow_with_abstract: Vec<&Block> = blocks
        .iter()
        .filter(|b| {
            crate::models::is_translatable(b)
                && !matches!(b.role.as_str(), "table_cell" | "paper_title")
                && b.rect.width() >= 0.12 * page_w
                && b.rect.width() <= 0.56 * page_w
        })
        .collect();
    if let Some(bands) = detect_two_col_pair(&narrow_with_abstract, page_w) {
        return bands;
    }
    if !blocks.is_empty() {
        vec![(
            blocks
                .iter()
                .map(|b| b.rect.x0)
                .fold(f64::INFINITY, f64::min),
            blocks
                .iter()
                .map(|b| b.rect.x1)
                .fold(f64::NEG_INFINITY, f64::max),
        )]
    } else {
        vec![(0.07 * page_w, 0.93 * page_w)]
    }
}

fn frame_column_for_rect(rect: &Rect, bands: &[(f64, f64)], is_anchor: bool) -> i32 {
    if is_anchor {
        return -1;
    }
    if bands.len() < 2 {
        return 0;
    }
    let mid = 0.5 * (bands[0].1 + bands[1].0);
    if rect.x0 < mid - 16.0 && rect.x1 > mid + 16.0 {
        return -1;
    }
    if rect.center_x() < mid {
        0
    } else {
        1
    }
}

/// Repair scrambled cross-column reading orders (e.g. `native_pdf` interleaving
/// left and right column blocks line-by-line on 2-col academic pages).
fn repair_interleaved_two_col_order(
    blocks: &mut [Block],
    column_bands: &BTreeMap<u32, Vec<(f64, f64)>>,
) {
    for (&page, bands) in column_bands {
        if bands.len() != 2 {
            continue;
        }
        let mid = 0.5 * (bands[0].1 + bands[1].0);
        let mut page_flow_idxs: Vec<usize> = blocks
            .iter()
            .enumerate()
            .filter(|(_, b)| {
                b.page == page
                    && crate::models::is_translatable(b)
                    && !role_in(&b.role, ANCHOR_ROLES)
            })
            .map(|(i, _)| i)
            .collect();
        if page_flow_idxs.len() < 4 {
            continue;
        }
        page_flow_idxs.sort_by(|&a, &b| {
            blocks[a].reading_order.cmp(&blocks[b].reading_order).then(
                blocks[a]
                    .rect
                    .y0
                    .partial_cmp(&blocks[b].rect.y0)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
        });

        let col_of = |r: &Rect| -> i8 {
            if r.x0 < mid - 16.0 && r.x1 > mid + 16.0 {
                -1
            } else if r.center_x() < mid {
                0
            } else {
                1
            }
        };

        // Detect back-and-forth Left <-> Right ping-pongs (Right -> Left with overlapping Y).
        let mut ping_pongs = 0usize;
        let mut prev_col: Option<(i8, f64)> = None;
        for &idx in &page_flow_idxs {
            let c = col_of(&blocks[idx].rect);
            if c == -1 {
                prev_col = None;
                continue;
            }
            if let Some((pc, py1)) = prev_col {
                if pc != c && (pc == 1 && c == 0 && blocks[idx].rect.y0 < py1 + 40.0) {
                    ping_pongs += 1;
                }
            }
            prev_col = Some((c, blocks[idx].rect.y1));
        }
        if ping_pongs == 0 {
            continue;
        }

        // Preserve full-width horizontal barriers (full-width blocks/floats) by splitting into
        // vertical bands separated by full-width spanning blocks.
        let mut span_ys: Vec<f64> = blocks
            .iter()
            .filter(|b| {
                b.page == page
                    && b.rect.x0 < mid - 16.0
                    && b.rect.x1 > mid + 16.0
                    && b.rect.width() > (bands[1].1 - bands[0].0) * 0.60
            })
            .map(|b| b.rect.y1)
            .collect();
        span_ys.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

        let band_index =
            |y: f64| -> usize { span_ys.iter().take_while(|&&sy| y >= sy - 2.0).count() };

        let saved_orders: Vec<i64> = page_flow_idxs
            .iter()
            .map(|&i| blocks[i].reading_order)
            .collect();
        page_flow_idxs.sort_by(|&a, &b| {
            let ra = &blocks[a].rect;
            let rb = &blocks[b].rect;
            let ba = band_index(ra.center_y());
            let bb = band_index(rb.center_y());
            let ca = col_of(ra);
            let cb = col_of(rb);
            ba.cmp(&bb)
                .then(ca.cmp(&cb))
                .then(
                    ra.y0
                        .partial_cmp(&rb.y0)
                        .unwrap_or(std::cmp::Ordering::Equal),
                )
                .then(
                    ra.x0
                        .partial_cmp(&rb.x0)
                        .unwrap_or(std::cmp::Ordering::Equal),
                )
        });
        for (&idx, &ro) in page_flow_idxs.iter().zip(saved_orders.iter()) {
            blocks[idx].reading_order = ro;
        }
    }
}

pub fn build_layout(bundle: &LoadedBundle) -> LayoutSkeleton {
    let page_sizes = bundle.page_sizes.clone();
    let page_count = page_sizes.keys().copied().max().unwrap_or(0);
    let mut blocks_working = bundle.blocks.clone();
    let mut warnings = bundle.warnings.clone();
    crate::bundle::demote_page1_author_rosters(&mut blocks_working, &page_sizes, &mut warnings);

    let mut column_counts: BTreeMap<u32, u32> = BTreeMap::new();
    let mut column_bands: BTreeMap<u32, Vec<(f64, f64)>> = BTreeMap::new();
    for page in 1..=page_count {
        let page_w = page_sizes.get(&page).copied().unwrap_or(DEFAULT_PAGE).0;
        let page_blocks: Vec<Block> = blocks_working
            .iter()
            .filter(|b| b.page == page && role_in(&b.role, BODY_ROLES))
            .cloned()
            .collect();
        let all_page_trans: Vec<Block> = blocks_working
            .iter()
            .filter(|b| b.page == page && crate::models::is_translatable(b))
            .cloned()
            .collect();
        let bands = if !all_page_trans.is_empty() {
            detect_page_columns(&all_page_trans, page_w)
        } else {
            detect_page_columns(&page_blocks, page_w)
        };
        column_counts.insert(page, bands.len().max(1) as u32);
        column_bands.insert(page, bands);
    }

    repair_interleaved_two_col_order(&mut blocks_working, &column_bands);

    let mut body_by_page: BTreeMap<u32, Vec<Block>> =
        (1..=page_count).map(|p| (p, Vec::new())).collect();
    for block in &blocks_working {
        if body_by_page.contains_key(&block.page) && role_in(&block.role, BODY_ROLES) {
            body_by_page
                .get_mut(&block.page)
                .unwrap()
                .push(block.clone());
        }
    }

    let mut translated: Vec<Block> = blocks_working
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
    // Search in reverse so a continuation block attaches to the immediately
    // preceding footnote in the same column rather than jumping back to footnote 1.
    let mut footnote_groups: Vec<Vec<Block>> = Vec::new();
    let mut footnote_group_by_id: HashMap<String, usize> = HashMap::new();
    for block in &translated {
        if block.role != "footnote" {
            continue;
        }
        let starts_new = new_footnote_re().is_match(&block.text);
        let mut matched: Option<usize> = None;
        if !starts_new {
            for (index, group) in footnote_groups.iter().enumerate().rev() {
                if group[0].page != block.page {
                    continue;
                }
                let union = Rect::from_union(&group.iter().map(|b| b.rect).collect::<Vec<_>>());
                if union.horizontal_overlap(&block.rect) <= 1.0 {
                    continue;
                }
                let last_rect = group.last().map(|b| b.rect).unwrap_or(union);
                if block.rect.y0 >= last_rect.y0 - 4.0 && block.rect.y0 - last_rect.y1 <= 24.0 {
                    matched = Some(index);
                }
                // Stop at the nearest preceding footnote group in this horizontal band
                // so we never skip over intermediate footnotes and double-stamp an earlier one.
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

    let mut raw_grouped: Vec<Vec<Block>> = Vec::new();
    let mut emitted_footnotes: HashSet<usize> = HashSet::new();
    for block in &translated {
        if block.role == "footnote" {
            let gi = footnote_group_by_id[&block.block_id];
            if emitted_footnotes.contains(&gi) {
                continue;
            }
            emitted_footnotes.insert(gi);
            raw_grouped.push(footnote_groups[gi].clone());
        } else {
            raw_grouped.push(vec![block.clone()]);
        }
    }

    let mut all_by_page: HashMap<u32, Vec<Block>> = HashMap::new();
    for block in &blocks_working {
        all_by_page
            .entry(block.page)
            .or_default()
            .push(block.clone());
    }

    // Flow-Container Merging:
    // Merge contiguous same-column body blocks and contiguous structured-abstract blocks
    // into unified flow containers when NO barrier (figure, table, footnote, caption,
    // copyright, or non-translatable chrome) lies vertically between them.
    // This eliminates the 35-45% vertical "Swiss-cheese" white voids created when
    // shorter Chinese paragraphs are pinned to every original English block's y0.
    fn is_abstract_role(role: &str) -> bool {
        matches!(role, "abstract_heading" | "abstract_body")
    }

    fn has_barrier_between(
        page: u32,
        y_top: f64,
        y_bot: f64,
        x0: f64,
        x1: f64,
        all_by_page: &HashMap<u32, Vec<Block>>,
        skip_ids: &HashSet<&str>,
    ) -> bool {
        let Some(blocks) = all_by_page.get(&page) else {
            return false;
        };
        let band = Rect::new(x0, y_top, x1, y_bot);
        for b in blocks {
            if skip_ids.contains(b.block_id.as_str()) {
                continue;
            }
            if b.rect.horizontal_overlap(&band) > 4.0
                && b.rect.y1 > y_top - 1.0
                && b.rect.y0 < y_bot + 1.0
            {
                return true;
            }
        }
        false
    }

    fn has_merged_collision(
        page: u32,
        p_rect: &Rect,
        c_rect: &Rect,
        all_by_page: &HashMap<u32, Vec<Block>>,
        skip_ids: &HashSet<&str>,
    ) -> bool {
        let Some(blocks) = all_by_page.get(&page) else {
            return false;
        };
        let candidate = p_rect.union(c_rect);
        for b in blocks {
            if skip_ids.contains(b.block_id.as_str()) {
                continue;
            }
            if b.rect.horizontal_overlap(&candidate) > 2.0
                && b.rect.vertical_overlap(&candidate) > 2.0
            {
                let already_hit_p = b.rect.horizontal_overlap(p_rect) > 2.0
                    && b.rect.vertical_overlap(p_rect) > 2.0;
                let already_hit_c = b.rect.horizontal_overlap(c_rect) > 2.0
                    && b.rect.vertical_overlap(c_rect) > 2.0;
                if !already_hit_p && !already_hit_c {
                    return true;
                }
            }
        }
        false
    }

    let mut grouped: Vec<Vec<Block>> = Vec::with_capacity(raw_grouped.len());
    for curr in raw_grouped {
        let can_merge_into_prev = if let Some(prev) = grouped.last() {
            let p_page = prev[0].page;
            let c_page = curr[0].page;
            if p_page != c_page {
                false
            } else {
                let p_abs = prev.iter().all(|b| is_abstract_role(&b.role));
                let c_abs = curr.iter().all(|b| is_abstract_role(&b.role));
                let p_anchor = prev.iter().all(|b| role_in(&b.role, ANCHOR_ROLES));
                let c_anchor = curr.iter().all(|b| role_in(&b.role, ANCHOR_ROLES));
                let p_rect = Rect::from_union(&prev.iter().map(|b| b.rect).collect::<Vec<_>>());
                let c_rect = Rect::from_union(&curr.iter().map(|b| b.rect).collect::<Vec<_>>());
                let vgap = c_rect.y0 - p_rect.y1;
                let union_x0 = p_rect.x0.min(c_rect.x0);
                let union_x1 = p_rect.x1.max(c_rect.x1);
                let skip_ids: HashSet<&str> = prev
                    .iter()
                    .chain(curr.iter())
                    .map(|b| b.block_id.as_str())
                    .collect();

                let (pw, ph) = page_sizes.get(&p_page).copied().unwrap_or(DEFAULT_PAGE);
                let barrier =
                    has_barrier_between(
                        p_page,
                        p_rect.y1,
                        c_rect.y0,
                        union_x0,
                        union_x1,
                        &all_by_page,
                        &skip_ids,
                    ) || has_merged_collision(p_page, &p_rect, &c_rect, &all_by_page, &skip_ids);
                let compatible = (p_abs && c_abs) || (!p_anchor && !c_anchor);
                let min_w = p_rect.width().min(c_rect.width()).max(1.0);
                let same_col_overlap = p_rect.horizontal_overlap(&c_rect) >= 0.35 * min_w;
                if compatible && !barrier && vgap < -4.0 && same_col_overlap {
                    // Vertically overlapping OCR blocks in the same column (e.g. native_pdf
                    // fragmented paragraphs) MUST share one flow container instead of
                    // creating overlapping separate frames that double-print Chinese lines.
                    true
                } else if compatible && !barrier && vgap >= -4.0 {
                    let prev_last = prev.last().unwrap();
                    let curr_first = &curr[0];
                    let a_is_head =
                        crate::models::role_in(&prev_last.role, crate::models::HEADING_ROLES);
                    let b_is_head =
                        crate::models::role_in(&curr_first.role, crate::models::HEADING_ROLES);
                    let a_ends_sentence = prev_last
                        .text
                        .trim_end()
                        .ends_with(['.', '!', '?', '。', '！', '？']);
                    let p_merge = crate::layout_model::predict_flow_merge_prob(
                        p_rect,
                        c_rect,
                        prev_last.font_size.max(8.0),
                        curr_first.font_size.max(8.0),
                        p_abs,
                        c_abs,
                        a_is_head,
                        b_is_head,
                        !p_anchor && !c_anchor,
                        false,
                        false,
                        barrier,
                        p_page == 1,
                        a_ends_sentence,
                        pw,
                        ph,
                    );
                    p_merge >= 0.55
                } else {
                    false
                }
            }
        } else {
            false
        };

        if can_merge_into_prev {
            grouped.last_mut().unwrap().extend(curr);
        } else {
            grouped.push(curr);
        }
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
        // Table cells keep their exact tight vertical bbox so erasure never touches adjacent rows.
        if group.len() == 1 && group[0].role == "table_cell" {
            return base;
        }
        let group_ids: HashSet<&str> = group.iter().map(|b| b.block_id.as_str()).collect();
        let mut next_block: Option<(f64, bool)> = None;
        if let Some(blocks) = all_by_page.get(&group[0].page) {
            for b in blocks {
                if !group_ids.contains(b.block_id.as_str())
                    && b.role != "table_cell"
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
        let mut max_bottom = match next_block {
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
        // Tight single-line table/figure captions often have glyph cap-height bbox (~8.2pt)
        // smaller than CJK line height (~9.5pt). Give them safe vertical clearance up to
        // `next_block.y0 - 2.0` so they are never silently dropped as overflow!
        let mut top_y = base.y0;
        if group.len() == 1
            && (matches!(group[0].role.as_str(), "table_caption" | "figure_caption")
                || role_in(&group[0].role, crate::models::HEADING_ROLES))
        {
            let fs = group[0].font_size.max(8.0);
            let need_h = if role_in(&group[0].role, crate::models::HEADING_ROLES) {
                fs * 1.32
            } else {
                fs * 1.40
            };
            if max_bottom - top_y < need_h {
                let deficit = need_h - (max_bottom - top_y);
                let top_pad = (deficit * 0.35).min(2.5);
                let bot_limit = next_block.map(|(ny, _)| ny - 1.5).unwrap_or(page_h * 0.95);
                top_y = (top_y - top_pad).max(0.0);
                max_bottom = (max_bottom + (deficit - top_pad))
                    .min(bot_limit)
                    .max(base.y1);
            }
        }
        Rect::new(base.x0, top_y, base.x1, max_bottom)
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
        let rect = slot_rect(
            group,
            page_h,
            if is_anchor { 4.0 } else { 0.2 },
            &all_by_page,
        );
        let page_bands = column_bands
            .get(&block.page)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let col = frame_column_for_rect(&rect, page_bands, is_anchor);
        // Coalesce overlapping non-anchor flow frames in the same page & column
        // (prevents fragmented OCR from producing stacked overlapping slots),
        // without widening across any anchor frame (e.g. Page-1 shaded abstract box).
        if !is_anchor {
            let candidate_idx = frames.iter().enumerate().rev().find_map(|(i, f)| {
                if f.page == block.page
                    && f.column == col
                    && f.column != -1
                    && f.rect.horizontal_overlap(&rect) > 4.0
                    && f.rect.vertical_overlap(&rect) > 2.0
                {
                    let merged_rect = f.rect.union(&rect);
                    let hits_anchor = frames.iter().any(|other| {
                        other.page == block.page
                            && other.column == -1
                            && other.rect.horizontal_overlap(&merged_rect) > 2.0
                            && other.rect.vertical_overlap(&merged_rect) > 2.0
                            && !(other.rect.horizontal_overlap(&f.rect) > 2.0
                                && other.rect.vertical_overlap(&f.rect) > 2.0)
                    });
                    if !hits_anchor {
                        return Some(i);
                    }
                }
                None
            });
            if let Some(idx) = candidate_idx {
                let existing = &mut frames[idx];
                existing.rect = existing.rect.union(&rect);
                existing
                    .block_ids
                    .extend(group.iter().map(|b| b.block_id.clone()));
                existing.order = existing
                    .order
                    .min(group.iter().map(|b| b.reading_order).min().unwrap_or(0));
                continue;
            }
        }
        frames.push(Frame {
            frame_id: format!("f{order:03}_p{}", block.page),
            page: block.page,
            column: col,
            rect,
            order: group.iter().map(|b| b.reading_order).min().unwrap_or(0),
            block_ids: group.iter().map(|b| b.block_id.clone()).collect(),
        });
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
    let two_col_bands: Vec<&Vec<(f64, f64)>> = column_bands
        .values()
        .filter(|bands| bands.len() == 2)
        .collect();
    let content_pages = body_by_page.values().filter(|v| !v.is_empty()).count();
    let template_columns = if !two_col_bands.is_empty()
        && two_col_bands.len() * 2 >= content_pages.max(1)
    {
        let lx0 = median(two_col_bands.iter().map(|b| b[0].0).collect()).unwrap_or(0.07 * page_w);
        let lx1 = median(two_col_bands.iter().map(|b| b[0].1).collect()).unwrap_or(0.48 * page_w);
        let rx0 = median(two_col_bands.iter().map(|b| b[1].0).collect()).unwrap_or(0.52 * page_w);
        let rx1 = median(two_col_bands.iter().map(|b| b[1].1).collect()).unwrap_or(0.93 * page_w);
        vec![(lx0, lx1), (rx0, rx1)]
    } else if !body_blocks.is_empty() {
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

    clamp_page1_abstract_column_collisions(
        &mut frames,
        &mut blocks_working,
        &mut column_bands,
        &mut column_counts,
        &template_columns,
        &page_sizes,
    );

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
        blocks: blocks_working,
        floats: bundle.floats.clone(),
        frames,
        column_counts,
        column_bands,
        template_columns,
        template_top,
        template_bottom: page_h * 0.93,
        warnings,
    }
}

/// Guard Page-1 2-column *Advanced Materials* / Wiley / Nature / RSNA layouts against
/// horizontal and vertical bleed between shaded abstract/callout boxes and adjacent
/// body columns:
/// 1. Right-column body frames never encroach leftward across the gutter into an
///    adjacent shaded abstract box (and vice versa on right-side abstract layouts).
/// 2. Shaded abstract/callout boxes never expand rightward into the opposite column's
///    horizontal span and never vertically overflow into neighboring blocks.
/// 3. Tightened Page-1 horizontal frame bounds are synced back to member blocks so
///    source-text erasure never strips text across the column gutter.
fn clamp_page1_abstract_column_collisions(
    frames: &mut [Frame],
    blocks: &mut [Block],
    column_bands: &mut BTreeMap<u32, Vec<(f64, f64)>>,
    column_counts: &mut BTreeMap<u32, u32>,
    template_columns: &[(f64, f64)],
    page_sizes: &BTreeMap<u32, (f64, f64)>,
) {
    const GUTTER_SAFETY_PAD: f64 = 4.0;
    const VERT_SAFETY_PAD: f64 = 3.0;
    const MIN_FRAME_W: f64 = 48.0;
    const MIN_FRAME_H: f64 = 16.0;

    let p1_w = page_sizes.get(&1).copied().unwrap_or(DEFAULT_PAGE).0;
    if p1_w <= 0.0 {
        return;
    }

    let role_by_id: HashMap<String, String> = blocks
        .iter()
        .map(|b| (b.block_id.clone(), b.role.clone()))
        .collect();
    let is_abs_or_callout = |f: &Frame| -> bool {
        f.page == 1
            && !f.block_ids.is_empty()
            && f.block_ids.iter().any(|bid| {
                matches!(
                    role_by_id.get(bid).map(String::as_str),
                    Some("abstract_body" | "abstract_heading" | "callout_box")
                )
            })
    };
    let is_body_flow = |f: &Frame| -> bool {
        f.page == 1
            && !is_abs_or_callout(f)
            && !f.block_ids.is_empty()
            && f.block_ids.iter().all(|bid| {
                !matches!(
                    role_by_id.get(bid).map(String::as_str),
                    Some("paper_title" | "table_cell" | "footnote")
                )
            })
    };

    let abs_idxs: Vec<usize> = frames
        .iter()
        .enumerate()
        .filter(|(_, f)| is_abs_or_callout(f))
        .map(|(i, _)| i)
        .collect();
    if abs_idxs.is_empty() {
        return;
    }

    // Inherit document-wide 2-column bands onto Page 1 if Page 1 collapsed to 1 column
    // (e.g. a noisy right-column OCR box straddled the gutter beside the shaded abstract box)
    // while Page 1 genuinely has narrow frames on both sides of the gutter.
    let p1_has_two_cols = column_bands.get(&1).map(|b| b.len() == 2).unwrap_or(false);
    if !p1_has_two_cols && template_columns.len() == 2 {
        let mid = 0.5 * (template_columns[0].1 + template_columns[1].0);
        let has_left = frames
            .iter()
            .any(|f| f.page == 1 && f.rect.width() <= 0.62 * p1_w && f.rect.center_x() < mid);
        let has_right = frames
            .iter()
            .any(|f| f.page == 1 && f.rect.width() <= 0.62 * p1_w && f.rect.center_x() >= mid);
        if has_left && has_right {
            column_bands.insert(1, template_columns.to_vec());
            column_counts.insert(1, 2);
        }
    }

    let two_col: Option<((f64, f64), (f64, f64))> = column_bands
        .get(&1)
        .filter(|b| b.len() == 2)
        .map(|b| (b[0], b[1]))
        .or_else(|| {
            if template_columns.len() == 2 {
                Some((template_columns[0], template_columns[1]))
            } else {
                None
            }
        });

    let body_idxs: Vec<usize> = frames
        .iter()
        .enumerate()
        .filter(|(_, f)| is_body_flow(f))
        .map(|(i, _)| i)
        .collect();

    let mut tightened_frames: HashSet<usize> = HashSet::new();

    // Pass A: Horizontal side-by-side collision & gutter clamp between Page-1 shaded
    // abstract/callout boxes and adjacent body/heading columns.
    for &ai in &abs_idxs {
        for &bi in &body_idxs {
            let a_rect = frames[ai].rect;
            let b_rect = frames[bi].rect;
            if a_rect.vertical_overlap(&b_rect) <= 1.0 {
                continue;
            }
            // Genuine full-width banners (> 65% of page width) are vertically stacked, not side-by-side.
            if a_rect.width() > 0.65 * p1_w || b_rect.width() > 0.65 * p1_w {
                continue;
            }
            let abs_on_left = a_rect.center_x() < b_rect.center_x();
            let (left_idx, right_idx) = if abs_on_left { (ai, bi) } else { (bi, ai) };
            let mut l_rect = frames[left_idx].rect;
            let mut r_rect = frames[right_idx].rect;

            if let Some(((_lx0, lx1), (rx0, _rx1))) = two_col {
                if rx0 > lx1 && l_rect.x0 < rx0 && r_rect.x1 > lx1 {
                    let gutter = rx0 - lx1;
                    let mid = 0.5 * (lx1 + rx0);
                    let half_pad = (gutter * 0.25).clamp(0.5 * GUTTER_SAFETY_PAD, 4.0);

                    let mut left_max_x1 = (mid - half_pad).max(l_rect.x0 + MIN_FRAME_W);
                    let mut right_min_x0 = (mid + half_pad).min(r_rect.x1 - MIN_FRAME_W);

                    // If the left frame is clean (within `lx1`) and the right frame bled leftward
                    // across the gutter, snap the right frame cleanly back to `rx0`.
                    if l_rect.x1 <= lx1 + 2.0 && r_rect.x0 < rx0 && r_rect.x0 < mid + half_pad {
                        right_min_x0 = right_min_x0.max(rx0.min(r_rect.x1 - MIN_FRAME_W));
                    }
                    // Symmetric: if the right frame is clean (at/right of `rx0`) and the left frame
                    // bled rightward across the gutter, snap the left frame cleanly back to `lx1`.
                    if r_rect.x0 >= rx0 - 2.0 && l_rect.x1 > lx1 && l_rect.x1 > mid - half_pad {
                        left_max_x1 = left_max_x1.min(lx1.max(l_rect.x0 + MIN_FRAME_W));
                    }

                    if l_rect.x1 > left_max_x1 {
                        l_rect.x1 = left_max_x1;
                        tightened_frames.insert(left_idx);
                    }
                    if r_rect.x0 < right_min_x0 {
                        r_rect.x0 = right_min_x0;
                        tightened_frames.insert(right_idx);
                    }
                }
            }

            // Final side-by-side safety invariant (also handles 1-page asymmetric sidebar layouts
            // where no symmetric 2-column bands were detected): enforce >= GUTTER_SAFETY_PAD gap.
            if l_rect.x1 > r_rect.x0 - GUTTER_SAFETY_PAD {
                let split = 0.5 * (l_rect.x1 + r_rect.x0);
                let new_l_x1 = (split - 0.5 * GUTTER_SAFETY_PAD).max(l_rect.x0 + MIN_FRAME_W);
                let new_r_x0 = (split + 0.5 * GUTTER_SAFETY_PAD).min(r_rect.x1 - MIN_FRAME_W);
                if new_l_x1 < l_rect.x1 {
                    l_rect.x1 = new_l_x1;
                    tightened_frames.insert(left_idx);
                }
                if new_r_x0 > r_rect.x0 {
                    r_rect.x0 = new_r_x0;
                    tightened_frames.insert(right_idx);
                }
            }

            frames[left_idx].rect = l_rect;
            frames[right_idx].rect = r_rect;
        }
    }

    // Re-evaluate `column` for tightened non-anchor Page-1 frames so previously straddling
    // right-column frames are no longer misclassified as full-width (`column == -1`).
    if let Some(p1_bands) = column_bands.get(&1).cloned() {
        for &idx in &tightened_frames {
            if is_body_flow(&frames[idx]) {
                frames[idx].column = frame_column_for_rect(&frames[idx].rect, &p1_bands, false);
            }
        }
    }

    // Pass B: Vertical collision clamp so Page-1 shaded abstract/callout boxes never
    // vertically overflow into neighboring frames or non-translatable blocks below/above.
    let total_frames = frames.len();
    for &ai in &abs_idxs {
        for oi in 0..total_frames {
            if oi == ai || frames[oi].page != 1 {
                continue;
            }
            let a_rect = frames[ai].rect;
            let o_rect = frames[oi].rect;
            if a_rect.horizontal_overlap(&o_rect) <= 4.0 {
                continue;
            }
            if a_rect.y0 < o_rect.y0 && a_rect.y1 > o_rect.y0 - VERT_SAFETY_PAD {
                let max_y1 = (o_rect.y0 - VERT_SAFETY_PAD).max(a_rect.y0 + MIN_FRAME_H);
                frames[ai].rect.y1 = frames[ai].rect.y1.min(max_y1);
                if frames[ai].rect.y1 > frames[oi].rect.y0 - VERT_SAFETY_PAD {
                    let min_y0 =
                        (frames[ai].rect.y1 + VERT_SAFETY_PAD).min(o_rect.y1 - MIN_FRAME_H);
                    frames[oi].rect.y0 = frames[oi].rect.y0.max(min_y0);
                }
            } else if o_rect.y0 < a_rect.y0 && o_rect.y1 > a_rect.y0 - VERT_SAFETY_PAD {
                let max_y1 = (a_rect.y0 - VERT_SAFETY_PAD).max(o_rect.y0 + MIN_FRAME_H);
                frames[oi].rect.y1 = frames[oi].rect.y1.min(max_y1);
            }
        }
        // Also clamp against non-translatable Page-1 blocks directly beneath the abstract box.
        let a_rect = frames[ai].rect;
        let abs_member_ids: HashSet<&str> =
            frames[ai].block_ids.iter().map(String::as_str).collect();
        let mut min_below_y0 = f64::INFINITY;
        for b in blocks.iter() {
            if b.page != 1
                || abs_member_ids.contains(b.block_id.as_str())
                || crate::models::is_translatable(b)
            {
                continue;
            }
            if b.rect.horizontal_overlap(&a_rect) > 4.0 && b.rect.y0 > a_rect.y0 + 12.0 {
                min_below_y0 = min_below_y0.min(b.rect.y0);
            }
        }
        if min_below_y0.is_finite() && frames[ai].rect.y1 > min_below_y0 - VERT_SAFETY_PAD {
            let max_y1 = (min_below_y0 - VERT_SAFETY_PAD).max(a_rect.y0 + MIN_FRAME_H);
            frames[ai].rect.y1 = frames[ai].rect.y1.min(max_y1);
        }
    }

    // Pass C: Sync tightened Page-1 horizontal bounds back to member blocks so
    // `compose.rs` source-text erasure never strips text across the column gutter.
    if !tightened_frames.is_empty() {
        let mut block_bounds: HashMap<&str, (f64, f64)> = HashMap::new();
        for &idx in &tightened_frames {
            let r = frames[idx].rect;
            for bid in &frames[idx].block_ids {
                block_bounds.insert(bid.as_str(), (r.x0, r.x1));
            }
        }
        for b in blocks.iter_mut() {
            if b.page == 1 {
                if let Some(&(min_x0, max_x1)) = block_bounds.get(b.block_id.as_str()) {
                    let nx0 = b.rect.x0.max(min_x0);
                    let nx1 = b.rect.x1.min(max_x1);
                    if nx1 - nx0 >= 12.0 {
                        b.rect.x0 = nx0;
                        b.rect.x1 = nx1;
                    }
                }
            }
        }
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

    #[test]
    fn detects_two_column_pages_and_prevents_footnote_jump_back() {
        let mut f_a = blk(
            "fa",
            1,
            "footnote",
            "<sup>a</sup>First affiliation.",
            534.0,
            10,
        );
        f_a.rect = Rect::new(42.0, 534.0, 291.0, 560.0);
        let mut f_b = blk(
            "fb",
            1,
            "footnote",
            "<sup>b</sup>Second affiliation.",
            575.0,
            11,
        );
        f_b.rect = Rect::new(42.0, 575.0, 291.0, 600.0);
        let mut f_esi = blk(
            "fesi",
            1,
            "footnote",
            "† Electronic supplementary info.",
            699.0,
            12,
        );
        f_esi.rect = Rect::new(42.0, 699.0, 291.0, 716.0);
        let mut f_eq = blk(
            "feq",
            1,
            "footnote",
            "Authors contributed equally.",
            720.0,
            13,
        );
        f_eq.rect = Rect::new(42.0, 720.0, 260.0, 728.0);

        let mut left1 = blk(
            "l1",
            1,
            "body_paragraph",
            "Left column paragraph one with plenty of academic prose.",
            450.0,
            1,
        );
        left1.rect = Rect::new(42.0, 450.0, 291.0, 520.0);
        let mut right1 = blk(
            "r1",
            1,
            "body_paragraph",
            "Right column paragraph one with plenty of academic prose.",
            450.0,
            2,
        );
        right1.rect = Rect::new(304.0, 450.0, 553.0, 520.0);

        let bundle = LoadedBundle {
            doc_id: "two_col".into(),
            page_sizes: [(1, (595.0, 800.0))].into_iter().collect(),
            blocks: vec![left1, right1, f_a, f_b, f_esi, f_eq],
            floats: vec![],
            warnings: vec![],
        };
        let layout = build_layout(&bundle);
        assert_eq!(layout.column_counts[&1], 2);
        assert_eq!(layout.column_bands[&1].len(), 2);
        assert_eq!(layout.template_columns.len(), 2);
        // `feq` must attach to `fesi` (y=699), NEVER jump back to `fa` (y=534).
        let fa_frame = layout
            .frames
            .iter()
            .find(|f| f.block_ids.contains(&"fa".to_string()))
            .unwrap();
        assert_eq!(fa_frame.block_ids, vec!["fa".to_string()]);
        let fesi_frame = layout
            .frames
            .iter()
            .find(|f| f.block_ids.contains(&"fesi".to_string()))
            .unwrap();
        assert_eq!(
            fesi_frame.block_ids,
            vec!["fesi".to_string(), "feq".to_string()]
        );
    }

    #[test]
    fn page1_advanced_materials_guards_right_column_and_abstract_box_bleed() {
        // Classic 2-column Advanced Materials Page-1 layout (595x842):
        // - Left shaded abstract box (`p1_abs`) slightly over-wide rightward (x1=312)
        //   and slightly overlapping left body block below (y1=416 vs y0=412).
        // - Right-column intro paragraph (`p1_r1`) noisy OCR x0=275 encroaching leftward
        //   into the shaded abstract box!
        // - Page 2 clean 2-column bands: left=(42..285), right=(304..553).
        let mut p1_title = blk(
            "p1_title",
            1,
            "paper_title",
            "High-Entropy Perovskite Catalysts for Oxygen Evolution",
            55.0,
            1,
        );
        p1_title.rect = Rect::new(42.0, 55.0, 553.0, 105.0);
        p1_title.font_size = 18.0;

        let mut p1_abs = blk(
            "p1_abs",
            1,
            "abstract_body",
            "Shaded abstract box summarizing high-entropy perovskite catalyst synthesis and electrocatalytic durability.",
            180.0,
            2,
        );
        p1_abs.rect = Rect::new(42.0, 180.0, 312.0, 416.0);

        let mut p1_r1 = blk(
            "p1_r1",
            1,
            "body_paragraph",
            "1. Introduction. Clean hydrogen generation via water electrolysis relies on robust oxygen evolution catalysts.",
            185.0,
            3,
        );
        p1_r1.rect = Rect::new(275.0, 185.0, 553.0, 345.0);

        let mut p1_r2 = blk(
            "p1_r2",
            1,
            "body_paragraph",
            "Recent efforts have focused on transition-metal oxides with tunable electronic structures and high surface activity.",
            355.0,
            4,
        );
        p1_r2.rect = Rect::new(304.0, 355.0, 553.0, 680.0);

        let mut p1_l2 = blk(
            "p1_l2",
            1,
            "body_paragraph",
            "Left-column continuation below the shaded abstract box discussing experimental procedures and characterizations.",
            412.0,
            5,
        );
        p1_l2.rect = Rect::new(42.0, 412.0, 285.0, 700.0);

        let mut p2_l = blk(
            "p2_l",
            2,
            "body_paragraph",
            "Page two left column body paragraph establishing canonical left column margin bounds.",
            70.0,
            6,
        );
        p2_l.rect = Rect::new(42.0, 70.0, 285.0, 420.0);

        let mut p2_r = blk(
            "p2_r",
            2,
            "body_paragraph",
            "Page two right column body paragraph establishing canonical right column margin bounds.",
            70.0,
            7,
        );
        p2_r.rect = Rect::new(304.0, 70.0, 553.0, 420.0);

        let bundle = LoadedBundle {
            doc_id: "adv_mater_p1".into(),
            page_sizes: [(1, (595.0, 842.0)), (2, (595.0, 842.0))]
                .into_iter()
                .collect(),
            blocks: vec![p1_title, p1_abs, p1_r1, p1_r2, p1_l2, p2_l, p2_r],
            floats: vec![],
            warnings: vec![],
        };
        let layout = build_layout(&bundle);
        assert_eq!(layout.column_counts[&1], 2);

        let abs_frame = layout
            .frames
            .iter()
            .find(|f| f.block_ids.contains(&"p1_abs".to_string()))
            .expect("abstract frame");
        let r1_frame = layout
            .frames
            .iter()
            .find(|f| f.block_ids.contains(&"p1_r1".to_string()))
            .expect("right-column frame");
        let l2_frame = layout
            .frames
            .iter()
            .find(|f| f.block_ids.contains(&"p1_l2".to_string()))
            .expect("left-below frame");

        // Horizontal gutter invariant: shaded abstract box stays left of gutter,
        // right-column body stays right of gutter, >= 4pt safety gap, ZERO horizontal overlap.
        assert!(
            abs_frame.rect.x1 <= 292.5,
            "abstract box must not bleed rightward into right column: {:?}",
            abs_frame.rect
        );
        assert!(
            r1_frame.rect.x0 >= 296.5,
            "right-column body must not bleed leftward into abstract box: {:?}",
            r1_frame.rect
        );
        assert!(
            abs_frame.rect.x1 + 4.0 <= r1_frame.rect.x0,
            "expected >=4pt gutter between abstract {:?} and right col {:?}",
            abs_frame.rect,
            r1_frame.rect
        );
        assert_eq!(
            r1_frame.column, 1,
            "clamped right-column frame must be tagged as column 1"
        );

        // Vertical non-overflow invariant: abstract box never bleeds into left block below.
        assert!(
            abs_frame.rect.y1 <= l2_frame.rect.y0 - 2.5,
            "abstract box {:?} must not vertically overlap block below {:?}",
            abs_frame.rect,
            l2_frame.rect
        );

        // Synced block rects must also obey the gutter so compose.rs never erases across columns.
        let abs_block = layout
            .blocks
            .iter()
            .find(|b| b.block_id == "p1_abs")
            .unwrap();
        let r1_block = layout
            .blocks
            .iter()
            .find(|b| b.block_id == "p1_r1")
            .unwrap();
        assert!(
            abs_block.rect.x1 + 4.0 <= r1_block.rect.x0,
            "synced block rects must preserve gutter: abs={:?}, r1={:?}",
            abs_block.rect,
            r1_block.rect
        );
    }

    #[test]
    fn page1_asymmetric_sidebar_abstract_box_enforces_horizontal_gutter() {
        let mut sidebar_abs = blk(
            "p1_callout",
            1,
            "callout_box",
            "Graphical abstract and highlights box on left sidebar.",
            180.0,
            1,
        );
        sidebar_abs.rect = Rect::new(42.0, 180.0, 230.0, 400.0);

        let mut wide_right = blk(
            "p1_right",
            1,
            "body_paragraph",
            "Main introduction paragraph sitting beside an asymmetric left abstract sidebar.",
            185.0,
            2,
        );
        wide_right.rect = Rect::new(222.0, 185.0, 553.0, 450.0);

        let bundle = LoadedBundle {
            doc_id: "asymmetric_p1".into(),
            page_sizes: [(1, (595.0, 842.0))].into_iter().collect(),
            blocks: vec![sidebar_abs, wide_right],
            floats: vec![],
            warnings: vec![],
        };
        let layout = build_layout(&bundle);
        let abs_frame = layout
            .frames
            .iter()
            .find(|f| f.block_ids.contains(&"p1_callout".to_string()))
            .unwrap();
        let right_frame = layout
            .frames
            .iter()
            .find(|f| f.block_ids.contains(&"p1_right".to_string()))
            .unwrap();
        assert!(
            abs_frame.rect.x1 + 3.9 <= right_frame.rect.x0,
            "asymmetric sidebar {:?} and right body {:?} must maintain >=4pt gutter",
            abs_frame.rect,
            right_frame.rect
        );
    }
}
