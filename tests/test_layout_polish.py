
from paperforge_trans.models import Block, Frame, LayoutSkeleton, Rect, TranslationUnit
from paperforge_trans.typeset import ApproxMeasurer, PlacedLine, typeset_units


def _layout(frame, role="body_paragraph"):
    layout = LayoutSkeleton(
        doc_id="test",
        page_sizes={1: (600, 800)},
        blocks=[Block("b", 1, role, "", frame.rect, 1)],
        floats=[],
        frames=[frame],
        column_counts={},
        column_bands={},
        template_columns=[(40, 560)],
        template_top=40,
        template_bottom=760,
    )
    return layout


def _unit(text, *, role="body_paragraph", kind="paragraph"):
    return TranslationUnit("u", kind, role, text, ["b"], 10, target_text=text)


def test_cjk_body_justifies_continuations_but_not_last_line():
    frame = Frame("f", 1, 0, Rect(40, 40, 135, 500), 1, ["b"])
    result = typeset_units(
        [_unit("人工智能医学影像分析研究具有重要临床应用价值。")],
        _layout(frame),
        ApproxMeasurer(),
        cjk=True,
    )
    assert len(result.lines) > 1
    assert result.lines[0].justify and result.lines[0].char_spacing > 0
    assert not result.lines[-1].justify and result.lines[-1].char_spacing == 0


def test_english_body_is_not_justified():
    frame = Frame("f", 1, 0, Rect(40, 40, 135, 500), 1, ["b"])
    result = typeset_units(
        [_unit("English words continue across several wrapped lines here.")],
        _layout(frame),
        ApproxMeasurer(),
        cjk=True,
    )
    assert len(result.lines) > 1
    assert all(not line.justify for line in result.lines)


def test_title_is_centered_in_frame():
    frame = Frame("f", 1, -1, Rect(40, 40, 240, 500), 1, ["b"])
    result = typeset_units(
        [_unit("A short paper title", role="paper_title", kind="title")],
        _layout(frame, "paper_title"),
        ApproxMeasurer(),
    )
    line = result.lines[0]
    assert abs(line.rect.x0 - (40 + (200 - line.rect.width) / 2)) < 1e-6


def test_compose_applies_and_resets_character_spacing():
    import io

    from reportlab.pdfgen import canvas as rl_canvas

    import paperforge_trans.compose as compose
    from paperforge_trans.typeset import resolve_typography

    typography = resolve_typography()
    if typography is None:
        import pytest

        pytest.skip("no CJK-capable font available")
    font = typography.body_cjk
    buf = io.BytesIO()
    c = rl_canvas.Canvas(buf, pagesize=(300, 100), pageCompression=0)
    line = PlacedLine("u", 1, "AB", Rect(10, 10, 80, 12), 10, char_spacing=1.5)
    compose._draw_rich_line(c, line, typography, {font: compose.register_reportlab_font(font)}, 100)
    c.showPage()
    c.save()
    content = buf.getvalue().decode("latin-1", errors="ignore")
    assert "Tc" in content
    # A following normal line must not inherit spacing.
    buf2 = io.BytesIO()
    c2 = rl_canvas.Canvas(buf2, pagesize=(300, 100), pageCompression=0)
    plain = PlacedLine("u", 1, "CD", Rect(10, 10, 80, 12), 10)
    compose._draw_rich_line(c2, plain, typography, {font: compose.register_reportlab_font(font)}, 100)
    c2.showPage()
    c2.save()
    assert "Tc" not in buf2.getvalue().decode("latin-1", errors="ignore")
