import json
from pathlib import Path

from paperforge_trans.bundle import load_bundle
from paperforge_trans.layout import build_layout
from paperforge_trans.models import Block, Frame, LayoutSkeleton, Rect
from paperforge_trans.units import build_units


def _write_metadata_bundle(root: Path) -> None:
    (root / "derived").mkdir(parents=True)
    (root / "evidence").mkdir(parents=True)
    (root / "exports").mkdir(parents=True)
    (root / "quality").mkdir(parents=True)
    resolved = {
        "doc_id": "meta_doc",
        "blocks": [
            {
                "block_id": "p1_b0",
                "page": 1,
                "role": "figure_asset",
                "text": "",
                "bbox": {"space": "provider", "x0": 40, "y0": 300, "x1": 560, "y1": 500},
                "reading_order": 1,
            },
            {
                "block_id": "p1_b1",
                "page": 1,
                "role": "figure_caption",
                "text": "Fig. 1 | caption",
                "bbox": {"space": "provider", "x0": 40, "y0": 510, "x1": 560, "y1": 550},
                "reading_order": 2,
            },
            {
                "block_id": "p1_b2",
                "page": 1,
                "role": "body_paragraph",
                "text": "inner chart label",
                "bbox": {"space": "provider", "x0": 100, "y0": 350, "x1": 200, "y1": 370},
                "reading_order": 3,
            },
            {
                "block_id": "p1_b3",
                "page": 1,
                "role": "table_asset",
                "text": "",
                "bbox": {"space": "provider", "x0": 40, "y0": 600, "x1": 560, "y1": 700},
                "reading_order": 4,
            },
            {
                "block_id": "p1_b4",
                "page": 1,
                "role": "table_caption",
                "text": "Table 1 | caption",
                "bbox": {"space": "provider", "x0": 40, "y0": 710, "x1": 560, "y1": 740},
                "reading_order": 5,
            },
            {
                "block_id": "p1_b5",
                "page": 1,
                "role": "section_heading",
                "text": "Methods",
                "bbox": {"space": "provider", "x0": 40, "y0": 60, "x1": 200, "y1": 80},
                "reading_order": 6,
            },
            {
                "block_id": "p1_b6",
                "page": 1,
                "role": "body_paragraph",
                "text": "body text",
                "bbox": {"space": "provider", "x0": 40, "y0": 560, "x1": 560, "y1": 590},
                "reading_order": 7,
            },
        ],
        "figures": [
            {
                "figure_id": "figure_001",
                "page": 1,
                "asset_block_ids": ["p1_b0"],
                "caption_block_ids": ["p1_b1"],
                "inner_text_block_ids": ["p1_b2"],
                "caption_text": "Fig. 1 | caption",
            }
        ],
        "tables": [
            {
                "table_id": "table_001",
                "page": 1,
                "asset_block_ids": ["p1_b3"],
                "caption_block_ids": ["p1_b4"],
                "caption_text": "Table 1 | caption",
            }
        ],
    }
    (root / "derived" / "resolved_document.json").write_text(json.dumps(resolved), encoding="utf-8")
    (root / "exports" / "structure-tree.json").write_text(
        json.dumps({"nodes": [{"block_id": "p1_b5", "level": 2, "children": []}]}),
        encoding="utf-8",
    )
    (root / "quality" / "readiness.json").write_text(
        json.dumps(
            {
                "user_readiness": {"status": "yellow", "score": 0.7},
                "recommended_use": {"figure_table_reasoning": {"status": "blocked", "reasons": ["gap"]}},
            }
        ),
        encoding="utf-8",
    )
    (root / "evidence" / "document_evidence.json").write_text(
        json.dumps(
            {
                "pages": [
                    {
                        "page": 1,
                        "page_width_pt": 600.0,
                        "page_height_pt": 800.0,
                        "spans_by_block": {},
                    }
                ]
            }
        ),
        encoding="utf-8",
    )


def test_bundle_uses_figure_table_structure_and_quality_metadata(tmp_path: Path) -> None:
    root = tmp_path / "bundle"
    _write_metadata_bundle(root)
    bundle = load_bundle(root)
    by_id = {b.block_id: b for b in bundle.blocks}
    assert by_id["p1_b1"].owner_id == "figure_001"
    assert by_id["p1_b4"].owner_id == "table_001"
    assert by_id["p1_b2"].role == "figure_inner_text"
    assert by_id["p1_b5"].heading_level == 2
    kinds = {f.kind for f in bundle.floats}
    assert {"figure", "table"} <= kinds
    assert any("OCR readiness status is yellow" in w for w in bundle.warnings)
    assert any("figure_table_reasoning" in w for w in bundle.warnings)
    layout = build_layout(bundle)
    caption_frames = [f for f in layout.frames if "p1_b1" in f.block_ids]
    assert caption_frames and caption_frames[0].block_ids == ["p1_b1"]


def test_caption_continuation_merges_across_pages_by_owner() -> None:
    blocks = [
        Block("p1_c", 1, "figure_caption", "Fig. 1 | first part", Rect(40, 100, 560, 120), 1, owner_id="fig1"),
        Block("p2_c", 2, "figure_caption", "second part", Rect(40, 100, 560, 120), 2, owner_id="fig1"),
    ]
    layout = LayoutSkeleton(
        doc_id="doc",
        page_sizes={1: (600.0, 800.0), 2: (600.0, 800.0)},
        blocks=blocks,
        floats=[],
        frames=[
            Frame("f1", 1, -1, Rect(40, 100, 560, 200), 1, ["p1_c"]),
            Frame("f2", 2, -1, Rect(40, 100, 560, 200), 2, ["p2_c"]),
        ],
        column_counts={1: 1, 2: 1},
        column_bands={1: [(40, 560)], 2: [(40, 560)]},
        template_columns=[(40, 560)],
        template_top=60,
        template_bottom=760,
    )
    units = build_units(layout)
    assert len(units) == 1
    assert units[0].block_ids == ["p1_c", "p2_c"]
