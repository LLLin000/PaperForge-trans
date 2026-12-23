"""Build layout frames directly from PaperForge-ocr block slots."""

from __future__ import annotations

import re
import statistics

from .bundle import LoadedBundle
from .models import BODY_ROLES, Block, Frame, LayoutSkeleton, Rect, is_translatable

_ANCHOR_ROLES = frozenset(
    {
        "paper_title",
        "abstract_heading",
        "abstract_body",
        "figure_caption",
        "table_caption",
        "footnote",
    }
)
_NEW_FOOTNOTE_RE = re.compile(r"^\s*(?:\$\s*\^\s*(?:\{[^}]*\}|[*∗†‡\d])\s*\$|[†‡*∗]|<sup>)")


def build_layout(bundle: LoadedBundle) -> LayoutSkeleton:
    """Create one frame per translatable block, preserving POCR reading order."""
    page_sizes = dict(bundle.page_sizes)
    page_count = max(page_sizes) if page_sizes else 0
    body_by_page = {page: [] for page in range(1, page_count + 1)}
    for block in bundle.blocks:
        if block.page in body_by_page and block.role in BODY_ROLES:
            body_by_page[block.page].append(block)

    translated = sorted(
        (b for b in bundle.blocks if is_translatable(b)),
        key=lambda b: (b.reading_order, b.page, b.rect.y0, b.rect.x0),
    )
    # Footnote blocks form anchor regions per column/band, not one full-width
    # union: two-column papers can have footnotes in both columns at different
    # y positions, and a full-width union would overlap the opposite column.
    footnote_groups: list[list[Block]] = []
    footnote_group_by_id: dict[str, int] = {}
    for block in translated:
        if block.role != "footnote":
            continue
        matched: int | None = None
        starts_new = bool(_NEW_FOOTNOTE_RE.match(block.text))
        for index, group in enumerate(footnote_groups):
            if starts_new or group[0].page != block.page:
                continue
            union = Rect.from_union([b.rect for b in group])
            if union.horizontal_overlap(block.rect) > 1.0:
                matched = index
                break
        if matched is None:
            matched = len(footnote_groups)
            footnote_groups.append([block])
        else:
            footnote_groups[matched].append(block)
        footnote_group_by_id[block.block_id] = matched
    grouped: list[list[Block]] = []
    emitted_footnotes: set[int] = set()
    for block in translated:
        if block.role == "footnote":
            group_index = footnote_group_by_id[block.block_id]
            if group_index in emitted_footnotes:
                continue
            emitted_footnotes.add(group_index)
            grouped.append(footnote_groups[group_index])
        else:
            grouped.append([block])

    all_by_page: dict[int, list[Block]] = {}
    for block in bundle.blocks:
        all_by_page.setdefault(block.page, []).append(block)

    def is_rule_barrier(b: Block) -> bool:
        return (not is_translatable(b)) or b.role == "footnote"

    def slot_rect(group: list[Block], page_h: float, *, margin: float) -> Rect:
        base = Rect.from_union([b.rect for b in group])
        group_ids = {b.block_id for b in group}
        next_block: tuple[float, bool] | None = None
        for b in all_by_page.get(group[0].page, []):
            if (
                b.block_id not in group_ids
                and b.rect.horizontal_overlap(base) > 1.0
                and b.rect.y0 > base.y0 + 1.0
                and b.rect.y1 > base.y0 + 1.0
            ):
                if next_block is None or b.rect.y0 < next_block[0]:
                    next_block = (b.rect.y0, is_rule_barrier(b))
        if next_block is None:
            max_bottom = max(base.y1, min(base.y1 + 2.0, page_h * 0.93))
        elif not next_block[1]:
            max_bottom = max(base.y1, next_block[0] - margin)
        else:
            safe_pad = max(0.0, min(2.0, next_block[0] - base.y1 - 10.0))
            max_bottom = base.y1 + safe_pad
        return Rect(base.x0, base.y0, base.x1, max_bottom)

    frames: list[Frame] = []
    for group in grouped:
        block = group[0]
        order = len(frames) + 1
        page_h = page_sizes.get(block.page, (595.276, 790.866))[1]
        is_anchor = all(b.role in _ANCHOR_ROLES for b in group)
        frames.append(
            Frame(
                frame_id=f"f{order:03d}_p{block.page}",
                page=block.page,
                column=-1 if is_anchor else 0,
                rect=slot_rect(group, page_h, margin=4.0 if is_anchor else 0.2),
                order=min(b.reading_order for b in group),
                block_ids=[b.block_id for b in group],
            )
        )

    column_counts = {page: 1 for page in range(1, page_count + 1)}
    column_bands = {}
    for page in range(1, page_count + 1):
        body = body_by_page[page]
        page_w, _ = page_sizes.get(page, (595.276, 790.866))
        column_bands[page] = (
            [(min(b.rect.x0 for b in body), max(b.rect.x1 for b in body))]
            if body
            else [(0.07 * page_w, 0.93 * page_w)]
        )

    body_blocks = [b for blocks in body_by_page.values() for b in blocks]
    page_w, page_h = page_sizes.get(1, (595.276, 790.866))
    template_columns = (
        [(min(b.rect.x0 for b in body_blocks), max(b.rect.x1 for b in body_blocks))]
        if body_blocks
        else [(0.07 * page_w, 0.93 * page_w)]
    )
    template_top = (
        statistics.median(min(b.rect.y0 for b in blocks) for blocks in body_by_page.values() if blocks)
        if body_blocks
        else 0.06 * page_h
    )

    return LayoutSkeleton(
        doc_id=bundle.doc_id,
        page_sizes=page_sizes,
        blocks=list(bundle.blocks),
        floats=list(bundle.floats),
        frames=frames,
        column_counts=column_counts,
        column_bands=column_bands,
        template_columns=template_columns,
        template_top=template_top,
        template_bottom=page_h * 0.93,
        warnings=list(bundle.warnings),
    )
