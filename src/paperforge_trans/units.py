"""Build translation units from the layout skeleton.

Paragraph blocks split by OCR or by column/page breaks are merged before
translation so the translator sees whole paragraphs, then re-flowed into
frames at typesetting time.
"""

from __future__ import annotations

import re

from .models import CAPTION_ROLES, HEADING_ROLES, LayoutSkeleton, TranslationUnit, is_translatable

_SENTENCE_END_RE = re.compile(r"[.!?。！？][\"'”’)\]]*$")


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

    units: list[TranslationUnit] = []
    for block in translated:
        kind = _unit_kind(block.role)
        if units:
            prev = units[-1]
            same_caption_frame = bool(
                prev.block_ids
                and block_frame.get(prev.block_ids[-1]) is not None
                and block_frame.get(prev.block_ids[-1]) == block_frame.get(block.block_id)
            )
            same_owner = bool(
                block.owner_id and block.owner_id == block_owner.get(prev.block_ids[-1], "")
            )
            if _can_merge(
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
                context="",
            )
        )
    return units
