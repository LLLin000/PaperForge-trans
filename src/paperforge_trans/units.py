"""Build translation units from the layout skeleton.

Paragraph blocks split by OCR or by column/page breaks are merged before
translation so the translator sees whole paragraphs, then re-flowed into
frames at typesetting time.
"""

from __future__ import annotations

import re

from .models import (
    CAPTION_ROLES,
    HEADING_ROLES,
    LayoutSkeleton,
    Rect,
    TranslationUnit,
    is_translatable,
)

_SENTENCE_END_RE = re.compile(r"[.!?。！？][\"'”’)\]]*$")
_NEW_FOOTNOTE_RE = re.compile(r"^\s*(?:\$\s*\^\s*(?:\{[^}]*\}|[*∗†‡\d])\s*\$|[†‡*∗]|<sup>)")


def _unit_kind(role: str) -> str:
    if role == "paper_title":
        return "title"
    if role in HEADING_ROLES:
        return "heading"
    if role in CAPTION_ROLES:
        return "caption"
    if role == "footnote":
        return "footnote"
    return "paragraph"


def _can_merge(
    prev: TranslationUnit,
    prev_role: str,
    role: str,
    text: str,
    *,
    caption_same_frame: bool = False,
    same_owner: bool = False,
) -> bool:
    stripped = prev.text.rstrip()
    if not stripped or not text.strip():
        return False
    if prev.kind == "caption" and role in CAPTION_ROLES and prev_role in CAPTION_ROLES:
        return (caption_same_frame or same_owner) and not _SENTENCE_END_RE.search(stripped)
    if prev.kind != "paragraph" or role != "body_paragraph" or prev_role != "body_paragraph":
        return False
    return not _SENTENCE_END_RE.search(stripped)


def _merge_text(left: str, right: str) -> str:
    left = left.rstrip()
    right = right.lstrip()
    if not left:
        return right
    if not right:
        return left
    if left.endswith("-") and right[:1].islower():
        return left[:-1] + right
    return left + " " + right


def build_units(layout: LayoutSkeleton) -> list[TranslationUnit]:
    """Return translation units in reading order."""
    translated = [
        b
        for b in sorted(layout.blocks, key=lambda b: (b.reading_order, b.page, b.rect.y0, b.rect.x0))
        if is_translatable(b)
    ]

    block_frame: dict[str, str] = {}
    for frame in layout.frames:
        for bid in frame.block_ids:
            block_frame[bid] = frame.frame_id
    block_owner = {b.block_id: b.owner_id for b in translated}
    block_page = {b.block_id: b.page for b in translated}
    block_by_id = {b.block_id: b for b in translated}
    floats_by_page: dict[int, list[Rect]] = {}
    for flt in layout.floats:
        floats_by_page.setdefault(flt.page, []).append(flt.rect)

    def float_between(prev_block, block) -> bool:
        if prev_block is None or prev_block.page != block.page:
            return False
        if block.rect.y0 <= prev_block.rect.y1:
            return False
        return any(
            flt.y0 >= prev_block.rect.y1 - 1.0 and flt.y1 <= block.rect.y0 + 1.0
            for flt in floats_by_page.get(block.page, [])
        )

    units: list[TranslationUnit] = []
    caption_owner_index: dict[str, int] = {}
    open_footnote: dict[int, int] = {}
    for block in translated:
        kind = _unit_kind(block.role)
        if kind == "footnote":
            existing_idx = open_footnote.get(block.page)
            if existing_idx is not None:
                prev_unit = units[existing_idx]
                prev_block = block_by_id.get(prev_unit.block_ids[-1])
                same_frame = bool(
                    block_frame.get(prev_unit.block_ids[-1]) is not None
                    and block_frame.get(prev_unit.block_ids[-1]) == block_frame.get(block.block_id)
                )
                same_band = bool(
                    prev_block is not None
                    and (
                        block.rect.vertical_overlap(prev_block.rect)
                        > 0.35 * min(block.rect.height, prev_block.rect.height)
                        or (
                            block_page.get(prev_unit.block_ids[-1]) == block.page
                            and units[-1] is prev_unit
                        )
                    )
                )
                continuation = bool(
                    not _NEW_FOOTNOTE_RE.match(block.text)
                    and (
                        same_frame
                        or (
                            same_band
                            and not _SENTENCE_END_RE.search(prev_unit.text.rstrip())
                        )
                    )
                )
                if continuation:
                    prev_unit.text = _merge_text(prev_unit.text, block.text)
                    prev_unit.block_ids.append(block.block_id)
                    continue
        if kind == "caption" and block.owner_id:
            owner_key = block.owner_id
            existing_idx = caption_owner_index.get(owner_key)
            if existing_idx is not None:
                target = units[existing_idx]
                target_prev = block_by_id.get(target.block_ids[-1])
                if not float_between(target_prev, block):
                    target.text = _merge_text(target.text, block.text)
                    target.block_ids.append(block.block_id)
                    target.font_size = max(target.font_size, float(block.font_size or 10.0))
                    if block.caption_label and not target.caption_label:
                        target.caption_label = block.caption_label
                    continue
        if units:
            prev = units[-1]
            prev_block = block_by_id.get(prev.block_ids[-1])
            has_float_between = float_between(prev_block, block)
            same_caption_frame = bool(
                prev.block_ids
                and block_frame.get(prev.block_ids[-1]) is not None
                and block_frame.get(prev.block_ids[-1]) == block_frame.get(block.block_id)
            )
            same_owner = bool(
                block.owner_id and block.owner_id == block_owner.get(prev.block_ids[-1], "")
            )
            if not has_float_between and _can_merge(
                prev,
                prev.role,
                block.role,
                block.text,
                caption_same_frame=same_caption_frame,
                same_owner=same_owner,
            ):
                prev.text = _merge_text(prev.text, block.text)
                prev.block_ids.append(block.block_id)
                continue
        units.append(
            TranslationUnit(
                unit_id=f"u{len(units) + 1:04d}",
                kind=kind,
                role=block.role,
                text=block.text.strip(),
                block_ids=[block.block_id],
                font_size=float(block.font_size or 10.0),
                heading_level=block.heading_level,
                context=block.section_context,
                owner_id=block.owner_id,
                caption_label=block.caption_label,
            )
        )
        if kind == "caption" and block.owner_id:
            caption_owner_index[block.owner_id] = len(units) - 1
        if kind == "footnote":
            open_footnote[block.page] = len(units) - 1
    return units
