"""Core geometry and layout data models for PaperForge-trans."""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Any


@dataclass(frozen=True, slots=True)
class Rect:
    """Axis-aligned rectangle in PDF points (top-left origin)."""

    x0: float
    y0: float
    x1: float
    y1: float

    @property
    def width(self) -> float:
        return max(0.0, self.x1 - self.x0)

    @property
    def height(self) -> float:
        return max(0.0, self.y1 - self.y0)

    @property
    def center_x(self) -> float:
        return (self.x0 + self.x1) / 2.0

    @property
    def center_y(self) -> float:
        return (self.y0 + self.y1) / 2.0

    def expand(self, pad: float) -> Rect:
        return Rect(self.x0 - pad, self.y0 - pad, self.x1 + pad, self.y1 + pad)

    def union(self, other: Rect) -> Rect:
        return Rect(
            min(self.x0, other.x0),
            min(self.y0, other.y0),
            max(self.x1, other.x1),
            max(self.y1, other.y1),
        )

    def intersection(self, other: Rect) -> Rect | None:
        x0 = max(self.x0, other.x0)
        y0 = max(self.y0, other.y0)
        x1 = min(self.x1, other.x1)
        y1 = min(self.y1, other.y1)
        if x1 <= x0 or y1 <= y0:
            return None
        return Rect(x0, y0, x1, y1)

    def horizontal_overlap(self, other: Rect) -> float:
        return max(0.0, min(self.x1, other.x1) - max(self.x0, other.x0))

    def vertical_overlap(self, other: Rect) -> float:
        return max(0.0, min(self.y1, other.y1) - max(self.y0, other.y0))

    def to_list(self) -> list[float]:
        return [self.x0, self.y0, self.x1, self.y1]

    @classmethod
    def from_list(cls, values: Any) -> Rect:
        x0, y0, x1, y1 = (float(v) for v in values)
        return cls(x0, y0, x1, y1)

    @classmethod
    def from_union(cls, rects: list[Rect]) -> Rect:
        if not rects:
            return cls(0.0, 0.0, 0.0, 0.0)
        return cls(
            min(r.x0 for r in rects),
            min(r.y0 for r in rects),
            max(r.x1 for r in rects),
            max(r.y1 for r in rects),
        )


# Roles that carry body text (used for column inference).
BODY_ROLES: frozenset[str] = frozenset(
    {
        "body_paragraph",
        "abstract_body",
        "callout_box",
        "backmatter_body",
        "footnote",
    }
)

HEADING_ROLES: frozenset[str] = frozenset(
    {
        "paper_title",
        "abstract_heading",
        "section_heading",
        "subsection_heading",
        "sub_subsection_heading",
        "frontmatter_heading",
        "reference_heading",
        "backmatter_heading",
    }
)

CAPTION_ROLES: frozenset[str] = frozenset({"figure_caption", "table_caption"})

# Roles whose text is translated and re-typeset.
TRANSLATE_ROLES: frozenset[str] = BODY_ROLES | HEADING_ROLES | CAPTION_ROLES

FORMULA_ROLES: frozenset[str] = frozenset(
    {"formula", "equation", "display_equation", "math_block", "math"}
)

# Roles that are fixed visual objects (never erased or reflowed).
FLOAT_ROLES: frozenset[str] = frozenset({"figure_asset", "table_asset"}) | FORMULA_ROLES

# Roles kept as original page background (never erased).
def is_translatable(block: Block) -> bool:
    """Whether a resolved block is text we translate and re-typeset."""
    if block.role not in TRANSLATE_ROLES or not block.text.strip():
        return False
    # Upstream occasionally labels badges/DOI lines on page 1 as body_paragraph.
    # Keep short frontmatter chrome out, but translate real prose/captions/footnotes
    # (sub-PDF bundles can mark every page as frontmatter).
    if block.zone.upper() == "FRONTMATTER":
        if block.role in HEADING_ROLES or block.role in CAPTION_ROLES:
            return True
        if block.role in ("abstract_body", "footnote"):
            return True
        if block.role == "body_paragraph" and len(block.text.strip()) >= 120:
            if any(
                marker in block.text
                for marker in ("✉", "@", "doi.org", "Received", "Accepted", "Published online")
            ):
                return False
            return True
        return False
    return True


CHROME_ROLES: frozenset[str] = frozenset(
    {
        "noise",
        "page_header",
        "page_footer",
        "watermark",
        "frontmatter_noise",
        "figure_inner_text",
        "reference_item",
    }
)


@dataclass(slots=True)
class Block:
    block_id: str
    page: int
    role: str
    text: str
    rect: Rect
    reading_order: int = 0
    heading_level: int | None = None
    font_size: float = 10.0
    zone: str = ""
    has_evidence_spans: bool = False
    owner_id: str = ""
    bold: bool = False
    italic: bool = False
    caption_label: str = ""
    section_context: str = ""


@dataclass(slots=True)
class FloatRegion:
    float_id: str
    kind: str
    page: int
    rect: Rect
    label: str = ""

    def to_dict(self) -> dict[str, Any]:
        return {
            "float_id": self.float_id,
            "kind": self.kind,
            "page": self.page,
            "bbox": self.rect.to_list(),
            "label": self.label,
        }


@dataclass(slots=True)
class Frame:
    frame_id: str
    page: int
    column: int  # -1 means full width
    rect: Rect
    order: int
    block_ids: list[str] = field(default_factory=list)

    def to_dict(self) -> dict[str, Any]:
        return {
            "frame_id": self.frame_id,
            "page": self.page,
            "column": self.column,
            "bbox": self.rect.to_list(),
            "order": self.order,
            "block_ids": list(self.block_ids),
        }


@dataclass(slots=True)
class LayoutSkeleton:
    doc_id: str
    page_sizes: dict[int, tuple[float, float]]
    blocks: list[Block]
    floats: list[FloatRegion]
    frames: list[Frame]
    column_counts: dict[int, int]
    column_bands: dict[int, list[tuple[float, float]]]
    template_columns: list[tuple[float, float]]
    template_top: float
    template_bottom: float
    warnings: list[str] = field(default_factory=list)

    @property
    def page_count(self) -> int:
        return max(self.page_sizes) if self.page_sizes else 0

    def translated_blocks_on_page(self, page: int) -> list[Block]:
        return [
            b
            for b in self.blocks
            if b.page == page and b.role in TRANSLATE_ROLES and b.text.strip()
        ]

    def to_dict(self) -> dict[str, Any]:
        return {
            "schema_version": "0.1.0",
            "doc_id": self.doc_id,
            "page_count": self.page_count,
            "page_sizes": {
                str(page): [w, h] for page, (w, h) in sorted(self.page_sizes.items())
            },
            "column_counts": {str(k): v for k, v in sorted(self.column_counts.items())},
            "column_bands": {
                str(k): [[x0, x1] for x0, x1 in v]
                for k, v in sorted(self.column_bands.items())
            },
            "template": {
                "columns": [[x0, x1] for x0, x1 in self.template_columns],
                "top": self.template_top,
                "bottom": self.template_bottom,
            },
            "frames": [f.to_dict() for f in self.frames],
            "floats": [f.to_dict() for f in self.floats],
            "blocks": [
                {
                    "block_id": b.block_id,
                    "page": b.page,
                    "role": b.role,
                    "text": b.text,
                    "bbox": b.rect.to_list(),
                    "reading_order": b.reading_order,
                    "heading_level": b.heading_level,
                     "font_size": b.font_size,
                     "has_evidence_spans": b.has_evidence_spans,
                     "owner_id": b.owner_id,
                     **({"bold": True} if b.bold else {}),
                     **({"italic": True} if b.italic else {}),
                     **({"caption_label": b.caption_label} if b.caption_label else {}),
                     **({"section_context": b.section_context} if b.section_context else {}),
                }
                for b in self.blocks
            ],
            "warnings": list(self.warnings),
        }


@dataclass(slots=True)
class TranslationUnit:
    unit_id: str
    kind: str  # title | heading | caption | paragraph | footnote
    role: str
    text: str
    block_ids: list[str]
    font_size: float = 10.0
    heading_level: int | None = None
    target_text: str = ""
    context: str = ""
    owner_id: str = ""
    bold: bool = False
    italic: bool = False
    caption_label: str = ""

    def to_dict(self) -> dict[str, Any]:
        return {
            "unit_id": self.unit_id,
            "kind": self.kind,
            "role": self.role,
            "block_ids": list(self.block_ids),
            "font_size": self.font_size,
            "heading_level": self.heading_level,
            "source_text": self.text,
            "target_text": self.target_text,
            "context": self.context,
            "owner_id": self.owner_id,
            **({"bold": True} if self.bold else {}),
            **({"italic": True} if self.italic else {}),
            **({"caption_label": self.caption_label} if self.caption_label else {}),
        }
