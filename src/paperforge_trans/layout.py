"""Infer a geometry skeleton (columns, flow frames, fixed floats) from OCR evidence.

The skeleton is deliberately *not* per-block: each flow frame is a column
segment between fixed visual obstacles.  Translated text flows through frames
in reading order and may re-wrap across frame boundaries, while float regions
(figures, tables, formulas) never move.
"""

from __future__ import annotations

import statistics
from collections import Counter

from .bundle import LoadedBundle
from .models import (
    BODY_ROLES,
    CAPTION_ROLES,
    Block,
    Frame,
    LayoutSkeleton,
    Rect,
    is_translatable,
)


def _cluster_centers(values: list[float], gap: float) -> list[list[int]]:
    """Cluster sorted values into groups separated by at least ``gap``."""
    order = sorted(range(len(values)), key=lambda i: values[i])
    clusters: list[list[int]] = []
    for idx in order:
        if not clusters:
            clusters.append([idx])
            continue
        last = clusters[-1]
        mean = sum(values[i] for i in last) / len(last)
        if values[idx] - mean > gap:
            clusters.append([idx])
        else:
            last.append(idx)
    return clusters


def infer_column_bands(body_blocks: list[Block], page_width: float) -> list[tuple[float, float]]:
    """Infer column x-extents from body-like translated blocks on one page."""
    if not body_blocks:
        return [(0.06 * page_width, 0.94 * page_width)]

    content_x0 = min(b.rect.x0 for b in body_blocks)
    content_x1 = max(b.rect.x1 for b in body_blocks)
    content_w = max(content_x1 - content_x0, 1.0)

    narrow = [b for b in body_blocks if b.rect.width < 0.58 * content_w]
    if len(narrow) < 2:
        return [(content_x0, content_x1)]

    centers = [b.rect.center_x for b in narrow]
    clusters = _cluster_centers(centers, gap=max(0.14 * content_w, 24.0))
    if len(clusters) < 2:
        return [(content_x0, content_x1)]

    # Two clusters are parallel columns only when their vertical spans overlap.
    # Keep the strongest connected component so stray narrow blocks (URLs,
    # badges, author lists) cannot drag the column bands together.
    n_clusters = len(clusters)
    parent = list(range(n_clusters))

    def find(a: int) -> int:
        while parent[a] != a:
            parent[a] = parent[parent[a]]
            a = parent[a]
        return a

    def union(a: int, b: int) -> None:
        ra, rb = find(a), find(b)
        if ra != rb:
            parent[rb] = ra

    for i in range(n_clusters):
        for j in range(i + 1, n_clusters):
            parallel = False
            for a in clusters[i]:
                for b in clusters[j]:
                    ba, bb = narrow[a].rect, narrow[b].rect
                    if ba.vertical_overlap(bb) > 0.2 * min(ba.height, bb.height):
                        parallel = True
                        break
                if parallel:
                    break
            if parallel:
                union(i, j)

    components: dict[int, list[int]] = {}
    for i in range(n_clusters):
        components.setdefault(find(i), []).append(i)
    best_component = max(
        components.values(),
        key=lambda comp: (sum(len(clusters[i]) for i in comp), len(comp)),
    )
    if len(best_component) < 2:
        return [(content_x0, content_x1)]

    bands: list[tuple[float, float]] = []
    for ci in best_component:
        cluster = clusters[ci]
        x0 = min(narrow[i].rect.x0 for i in cluster)
        x1 = max(narrow[i].rect.x1 for i in cluster)
        bands.append((x0, x1))
    bands.sort()

    merged: list[tuple[float, float]] = []
    for x0, x1 in bands:
        if merged and x0 < merged[-1][1] - 4.0:
            merged[-1] = (merged[-1][0], max(merged[-1][1], x1))
        else:
            merged.append((x0, x1))
    if len(merged) < 2:
        return [(content_x0, content_x1)]
    return merged


def _assign_columns(
    blocks: list[Block],
    bands: list[tuple[float, float]],
    content_w: float,
) -> dict[int, list[Block]]:
    """Assign translated blocks to column index (or -1 for full width)."""
    groups: dict[int, list[Block]] = {}
    if len(bands) == 1:
        for b in blocks:
            groups.setdefault(0, []).append(b)
        return groups

    for b in blocks:
        if b.rect.width > 0.58 * content_w:
            groups.setdefault(-1, []).append(b)
            continue
        overlaps = [
            max(0.0, min(b.rect.x1, bx1) - max(b.rect.x0, bx0)) for bx0, bx1 in bands
        ]
        best = max(range(len(bands)), key=lambda i: overlaps[i])
        if overlaps[best] <= 0.5:
            best = min(
                range(len(bands)),
                key=lambda i: abs(b.rect.center_x - (bands[i][0] + bands[i][1]) / 2.0),
            )
        groups.setdefault(best, []).append(b)
    return groups


def _split_runs(blocks: list[Block], gap_threshold: float) -> list[list[Block]]:
    ordered = sorted(blocks, key=lambda b: (b.rect.y0, b.rect.x0))
    runs: list[list[Block]] = []
    for block in ordered:
        if not runs:
            runs.append([block])
            continue
        prev = runs[-1][-1]
        prev_caption = prev.role in CAPTION_ROLES
        block_caption = block.role in CAPTION_ROLES
        caption_boundary = prev_caption != block_caption or (
            prev_caption
            and block_caption
            and bool(prev.owner_id)
            and bool(block.owner_id)
            and prev.owner_id != block.owner_id
        )
        if block.rect.y0 - prev.rect.y1 > gap_threshold or caption_boundary:
            runs.append([block])
        else:
            runs[-1].append(block)
    return runs


def _frame_bottom(
    *,
    frame_x0: float,
    frame_x1: float,
    content_y1: float,
    page_height: float,
    obstacles: list[Rect],
) -> float:
    blocker_y: float | None = None
    for rect in obstacles:
        if rect.horizontal_overlap(Rect(frame_x0, 0.0, frame_x1, page_height)) <= 1.0:
            continue
        if rect.y0 >= content_y1 - 1.0:
            if blocker_y is None or rect.y0 < blocker_y:
                blocker_y = rect.y0
    if blocker_y is not None:
        return max(content_y1, blocker_y - 4.0)
    return max(content_y1, page_height * 0.93)


def build_layout(bundle: LoadedBundle) -> LayoutSkeleton:
    """Build the column/frame skeleton from a loaded PaperForge-ocr bundle."""
    page_sizes = dict(bundle.page_sizes)
    page_count = max(page_sizes) if page_sizes else 0
    warnings: list[str] = []
    frames_raw: list[tuple[int, int, Frame]] = []
    column_counts: dict[int, int] = {}
    column_bands: dict[int, list[tuple[float, float]]] = {}
    body_top_by_page: list[float] = []
    body_bottom_by_page: list[float] = []

    for page in range(1, page_count + 1):
        page_w, page_h = page_sizes.get(page, (595.276, 790.866))
        page_blocks = [b for b in bundle.blocks if b.page == page]
        translated = [
            b
            for b in page_blocks
            if is_translatable(b) and b.rect.width > 0 and b.rect.height > 0
        ]
        body_like = [b for b in translated if b.role in BODY_ROLES] or translated
        bands = infer_column_bands(body_like, page_w)
        column_bands[page] = bands
        column_counts[page] = len(bands) if body_like else 1

        if body_like:
            body_top_by_page.append(min(b.rect.y0 for b in body_like))
            body_bottom_by_page.append(max(b.rect.y1 for b in body_like))

        if not translated:
            continue

        content_x0 = min(b.rect.x0 for b in body_like)
        content_x1 = max(b.rect.x1 for b in body_like)
        content_w = max(content_x1 - content_x0, 1.0)
        font_sizes = [b.font_size for b in translated if b.font_size > 0]
        median_font = statistics.median(font_sizes) if font_sizes else 10.0
        gap_threshold = max(10.0, 2.0 * median_font)

        groups = _assign_columns(translated, bands, content_w)
        page_floats = [f.rect for f in bundle.floats if f.page == page]
        page_footnotes = sorted(
            (b for b in translated if b.role == "footnote"),
            key=lambda b: (b.rect.y0, b.rect.x0, b.reading_order),
        )
        for col, group in groups.items():
            group = [b for b in group if b.role != "footnote"]
            for run in _split_runs(group, gap_threshold):
                block_ids = [b.block_id for b in run]
                run_id_set = set(block_ids)
                if col >= 0:
                    x0, x1 = bands[col]
                else:
                    x0 = min(b.rect.x0 for b in run)
                    x1 = max(b.rect.x1 for b in run)
                content_y1 = max(b.rect.y1 for b in run)
                obstacle_rects: list[Rect] = list(page_floats)
                for other in page_blocks:
                    if other.block_id not in run_id_set:
                        obstacle_rects.append(other.rect)
                bottom = _frame_bottom(
                    frame_x0=x0,
                    frame_x1=x1,
                    content_y1=content_y1,
                    page_height=page_h,
                    obstacles=obstacle_rects,
                )
                order_hint = min(b.reading_order for b in run)
                frame = Frame(
                    frame_id="",
                    page=page,
                    column=col,
                    rect=Rect(x0, min(b.rect.y0 for b in run), x1, bottom),
                    order=order_hint,
                    block_ids=block_ids,
                )
                frames_raw.append((page, order_hint, frame))
        if page_footnotes:
            if len(page_footnotes) == 1:
                foot = page_footnotes[0]
                x0, x1 = foot.rect.x0, foot.rect.x1
                column = -1
            else:
                x0 = min(b.rect.x0 for b in page_footnotes)
                x1 = max(b.rect.x1 for b in page_footnotes)
                column = -1
            foot_top = min(b.rect.y0 for b in page_footnotes)
            order_hint = min(b.reading_order for b in page_footnotes)
            frame = Frame(
                frame_id="",
                page=page,
                column=column,
                rect=Rect(x0, foot_top, x1, page_h * 0.93),
                order=order_hint,
                block_ids=[b.block_id for b in page_footnotes],
            )
            frames_raw.append((page, order_hint, frame))

    frames_raw.sort(key=lambda item: (item[0], item[1], item[2].rect.y0, item[2].rect.x0))
    frames: list[Frame] = []
    for idx, (_, _, frame) in enumerate(frames_raw, start=1):
        frame.order = idx
        frame.frame_id = f"f{idx:03d}_p{frame.page}"
        frames.append(frame)

    # Extension page template: dominant column layout with median margins.
    template_columns: list[tuple[float, float]] = []
    if body_top_by_page:
        counts = [c for p, c in column_counts.items() if any(b.page == p for b in bundle.blocks if b.role in BODY_ROLES)]
        dominant = Counter(counts).most_common(1)[0][0] if counts else 1
        sample_pages = [p for p, c in column_counts.items() if c == dominant and column_bands.get(p)]
        if sample_pages:
            band_count = max(len(column_bands[p]) for p in sample_pages)
            for i in range(band_count):
                x0s = [column_bands[p][i][0] for p in sample_pages if len(column_bands[p]) > i]
                x1s = [column_bands[p][i][1] for p in sample_pages if len(column_bands[p]) > i]
                template_columns.append((statistics.median(x0s), statistics.median(x1s)))
    if not template_columns:
        page_w0, _ = page_sizes.get(1, (595.276, 790.866))
        template_columns = [(0.07 * page_w0, 0.93 * page_w0)]

    page_h0 = page_sizes.get(1, (595.276, 790.866))[1]
    template_top = statistics.median(body_top_by_page) if body_top_by_page else 0.06 * page_h0
    template_bottom = page_h0 * 0.93

    all_warnings = list(bundle.warnings) + warnings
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
        template_bottom=template_bottom,
        warnings=all_warnings,
    )
