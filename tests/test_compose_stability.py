from pathlib import Path

import pytest

from paperforge_trans.compose import compose_pdf
from paperforge_trans.models import Block, Frame, LayoutSkeleton, Rect
from paperforge_trans.pipeline import TransformRequest, transform
from paperforge_trans.translate import MockProvider
from paperforge_trans.typeset import PlacedLine, TypesetResult, resolve_typography


def _layout() -> LayoutSkeleton:
    block = Block(
        "p1_b0",
        1,
        "body_paragraph",
        "original text",
        Rect(40, 80, 260, 110),
        1,
        font_size=10.0,
    )
    return LayoutSkeleton(
        doc_id="doc",
        page_sizes={1: (300.0, 400.0)},
        blocks=[block],
        floats=[],
        frames=[Frame("f1", 1, -1, Rect(40, 80, 260, 300), 1, ["p1_b0"])],
        column_counts={1: 1},
        column_bands={1: [(40, 260)]},
        template_columns=[(40, 260)],
        template_top=60,
        template_bottom=380,
    )


def test_compose_preserves_metadata_outlines_and_annotations(tmp_path: Path) -> None:
    pytest.importorskip("reportlab")
    pytest.importorskip("pypdf")
    typography = resolve_typography()
    if typography is None:
        pytest.skip("No CJK-capable font available")
    source = tmp_path / "source.pdf"
    from pypdf import PdfReader, PdfWriter
    from reportlab.pdfgen import canvas

    c = canvas.Canvas(str(source), pagesize=(300, 400))
    c.setFont("Helvetica", 10)
    c.drawString(40, 300, "original text")
    c.linkURL("https://example.com", (40, 290, 120, 310))
    c.showPage()
    c.save()

    reader = PdfReader(str(source))
    writer = PdfWriter(clone_from=reader)
    writer.add_metadata({"/Title": "Stability fixture"})
    writer.add_outline_item("Intro", 0)
    annotated = tmp_path / "annotated.pdf"
    with annotated.open("wb") as fh:
        writer.write(fh)

    out = tmp_path / "out.pdf"
    layout = _layout()
    typeset = TypesetResult(
        1.0,
        [PlacedLine("u1", 1, "译文正文", Rect(40, 80, 200, 96), 10.0, "body")],
    )
    compose_pdf(annotated, out, layout, typeset, typography=typography)

    result = PdfReader(str(out))
    assert result.metadata is not None
    assert result.metadata.title == "Stability fixture"
    assert result.outline
    assert len(result.pages[0].get("/Annots", [])) >= 1
    assert "译文正文" in (result.pages[0].extract_text() or "")


def test_pipeline_rejects_password_protected_pdf(tmp_path: Path) -> None:
    pytest.importorskip("reportlab")
    pytest.importorskip("pypdf")
    from pypdf import PdfReader, PdfWriter
    from reportlab.pdfgen import canvas

    source = tmp_path / "source.pdf"
    c = canvas.Canvas(str(source), pagesize=(300, 400))
    c.drawString(40, 300, "original")
    c.showPage()
    c.save()
    writer = PdfWriter(clone_from=PdfReader(str(source)))
    writer.encrypt(user_password="secret", owner_password="owner")
    protected = tmp_path / "protected.pdf"
    with protected.open("wb") as fh:
        writer.write(fh)

    with pytest.raises(ValueError, match="password-protected"):
        transform(
            TransformRequest(
                pdf_path=protected,
                bundle_dir=tmp_path / "bundle",
                output_dir=tmp_path / "out",
                provider=MockProvider(),
                layout_only=True,
            )
        )


def test_pipeline_rejects_malformed_pdf(tmp_path: Path) -> None:
    bad = tmp_path / "bad.pdf"
    bad.write_bytes(b"%PDF-1.4\nnot a real pdf")
    with pytest.raises(ValueError, match="Invalid or unreadable PDF"):
        transform(
            TransformRequest(
                pdf_path=bad,
                bundle_dir=tmp_path / "bundle",
                output_dir=tmp_path / "out",
                provider=MockProvider(),
                layout_only=True,
            )
        )
