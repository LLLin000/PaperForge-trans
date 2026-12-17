import json
from pathlib import Path

import pytest

from paperforge_trans.pipeline import TransformRequest, transform
from paperforge_trans.translate import MockProvider
from paperforge_trans.typeset import resolve_font_path


def _span(text: str, rect: list[float], size: float = 10.0) -> dict:
    return {
        "text": text,
        "size": size,
        "bbox": {
            "space": "pdf_user",
            "x0": rect[0],
            "y0": rect[1],
            "x1": rect[2],
            "y1": rect[3],
        },
    }


def _write_synthetic_bundle(root: Path) -> None:
    (root / "derived").mkdir(parents=True)
    (root / "evidence").mkdir(parents=True)

    left_rect = [40.0, 60.0, 290.0, 140.0]
    right_rect = [310.0, 60.0, 560.0, 140.0]
    left_text = "Left column original paragraph about medical image segmentation."
    right_text = "Right column original paragraph about foundation models."

    resolved = {
        "doc_id": "synthetic_doc",
        "blocks": [
            {
                "block_id": "p1_l",
                "page": 1,
                "role": "body_paragraph",
                "text": left_text,
                "bbox": {"space": "provider", "x0": 40, "y0": 60, "x1": 290, "y1": 140},
                "reading_order": 1,
                "zone": "body",
            },
            {
                "block_id": "p1_r",
                "page": 1,
                "role": "body_paragraph",
                "text": right_text,
                "bbox": {"space": "provider", "x0": 310, "y0": 60, "x1": 560, "y1": 140},
                "reading_order": 2,
                "zone": "body",
            },
        ],
        "figures": [],
        "tables": [],
    }
    (root / "derived" / "resolved_document.json").write_text(
        json.dumps(resolved), encoding="utf-8"
    )

    rows = [
        {
            "block_id": "p1_l",
            "page": 1,
            "role": "body_paragraph",
            "bbox": left_rect,
            "text": left_text,
            "page_width": 600.0,
            "page_height": 800.0,
            "span_metadata": [{"size": 10.0}],
        },
        {
            "block_id": "p1_r",
            "page": 1,
            "role": "body_paragraph",
            "bbox": right_rect,
            "text": right_text,
            "page_width": 600.0,
            "page_height": 800.0,
            "span_metadata": [{"size": 10.0}],
        },
    ]
    (root / "derived" / "blocks.structured.jsonl").write_text(
        "".join(json.dumps(r) + "\n" for r in rows), encoding="utf-8"
    )

    evidence = {
        "pages": [
            {
                "page": 1,
                "page_width_pt": 600.0,
                "page_height_pt": 800.0,
                "spans_by_block": {
                    "p1_l": [_span(left_text, left_rect)],
                    "p1_r": [_span(right_text, right_rect)],
                },
            }
        ]
    }
    (root / "evidence" / "document_evidence.json").write_text(
        json.dumps(evidence), encoding="utf-8"
    )


def _write_synthetic_pdf(path: Path) -> None:
    from reportlab.pdfgen import canvas

    c = canvas.Canvas(str(path), pagesize=(600, 800))
    c.setFont("Helvetica", 10)
    c.drawString(40, 800 - 75, "Left column original paragraph about medical image")
    c.drawString(40, 800 - 90, "segmentation.")
    c.drawString(310, 800 - 75, "Right column original paragraph about foundation")
    c.drawString(310, 800 - 90, "models.")
    c.showPage()
    c.save()


def test_transform_end_to_end_with_mock_provider(tmp_path: Path) -> None:
    pytest.importorskip("reportlab")
    pytest.importorskip("pypdf")
    font = resolve_font_path("zh")
    if font is None:
        pytest.skip("No CJK-capable font on this runner")

    bundle_dir = tmp_path / "bundle"
    _write_synthetic_bundle(bundle_dir)
    pdf_path = tmp_path / "source.pdf"
    _write_synthetic_pdf(pdf_path)
    out_dir = tmp_path / "out"

    result = transform(
        TransformRequest(
            pdf_path=pdf_path,
            bundle_dir=bundle_dir,
            output_dir=out_dir,
            source_lang="en",
            target_lang="zh",
            provider=MockProvider(),
            preview=True,
            preview_pages=[1],
        )
    )

    assert result.translated_pdf is not None and result.translated_pdf.is_file()
    assert result.frame_count == 2 and result.float_count == 0
    layout_data = json.loads(result.layout_json.read_text(encoding="utf-8"))
    assert layout_data["column_counts"]["1"] == 2
    assert len(layout_data["frames"]) == 2
    assert result.preview_paths and result.preview_paths[0].is_file()

    payload = json.loads(result.translation_json.read_text(encoding="utf-8"))
    assert payload["schema_version"]
    assert len(payload["units"]) == 2
    perf = payload["performance"]
    stage_names = [stage["stage"] for stage in perf["stages"]]
    assert stage_names == [
        "load_bundle",
        "layout",
        "build_units",
        "translate",
        "typography",
        "typeset",
        "compose",
        "preview",
    ]
    assert perf["total_ms"] >= 0
    translate_effect = next(
        stage["effect"] for stage in perf["stages"] if stage["stage"] == "translate"
    )
    assert translate_effect["tasks"] >= 1
    assert translate_effect["provider_calls"] >= 1
    assert translate_effect["target_source_ratio"] > 0
    typeset_effect = next(
        stage["effect"] for stage in perf["stages"] if stage["stage"] == "typeset"
    )
    assert typeset_effect["lines"] >= 2
    assert typeset_effect["overflow"] is False
    assert result.performance["total_ms"] == perf["total_ms"]
    for unit in payload["units"]:
        assert unit["target_text"].startswith("【模拟译文】")
        assert unit["placed_lines"]
        for line in unit["placed_lines"]:
            assert line["page"] == 1

    # The translated PDF contains the new text and keeps one page.
    from pypdf import PdfReader

    reader = PdfReader(str(result.translated_pdf))
    assert len(reader.pages) == 1
    extracted = reader.pages[0].extract_text() or ""
    assert "模拟译文" in extracted
