from paperforge_trans.models import Frame, LayoutSkeleton, Rect, TranslationUnit
from paperforge_trans.typeset import (
    ApproxMeasurer,
    fit_typeset,
    typeset_units,
    wrap_text,
)


def _layout(frames: list[Frame], *, page_count: int = 1) -> LayoutSkeleton:
    return LayoutSkeleton(
        doc_id="synthetic",
        page_sizes={i: (600.0, 800.0) for i in range(1, page_count + 1)},
        blocks=[],
        floats=[],
        frames=frames,
        column_counts={},
        column_bands={},
        template_columns=[(40.0, 290.0), (310.0, 560.0)],
        template_top=40.0,
        template_bottom=760.0,
    )


def _unit(uid: str, text: str, *, role: str = "body_paragraph", kind: str = "paragraph", fs: float = 10.0) -> TranslationUnit:
    return TranslationUnit(
        unit_id=uid,
        kind=kind,
        role=role,
        text=text,
        block_ids=[f"b_{uid}"],
        font_size=fs,
        target_text=text,
    )


def test_wrap_text_respects_cjk_kinsoku_and_width() -> None:
    measurer = ApproxMeasurer()
    text = "人工智能在医学影像分析中的应用，非常重要。Hello world mixed 2026."
    lines = wrap_text(text, 80.0, 10.0, measurer)
    assert lines
    for line in lines:
        assert not line.startswith(("，", "。", "、"))
        assert measurer.width(line, 10.0) <= 80.0 + 1e-6
    assert "".join(lines).replace(" ", "").endswith("2026.")


def _flow_layout() -> LayoutSkeleton:
    flow = Frame(
        frame_id="flow",
        page=1,
        column=0,
        rect=Rect(40, 60, 250, 140),
        order=1,
        block_ids=["b_flow"],
    )
    caption = Frame(
        frame_id="caption",
        page=1,
        column=-1,
        rect=Rect(40, 500, 560, 560),
        order=2,
        block_ids=["b_cap"],
    )
    return _layout([flow, caption])


def test_flow_overflow_never_spills_into_anchor_caption_frame() -> None:
    layout = _flow_layout()
    flow_unit = _unit("flow", "word " * 80)
    cap_unit = _unit("cap", "Fig. 1 | A short caption", role="figure_caption", kind="caption")
    # anchor detection uses layout.blocks roles, so supply matching blocks
    from paperforge_trans.models import Block

    layout.blocks = [
        Block("b_flow", 1, "body_paragraph", "word", Rect(40, 60, 250, 140), 1, font_size=10),
        Block("b_cap", 1, "figure_caption", "Fig. 1 | caption", Rect(40, 500, 560, 560), 2, font_size=10),
    ]
    result = typeset_units([flow_unit, cap_unit], layout, ApproxMeasurer(), allow_extension=False)
    assert result.overflow is True
    # caption must stay in its own anchor frame on page 1
    cap_lines = [ln for ln in result.lines if ln.unit_id == "cap"]
    assert cap_lines
    assert all(ln.page == 1 and 500 <= ln.rect.y0 < 560 for ln in cap_lines)
    # flow lines must not enter caption frame
    flow_lines = [ln for ln in result.lines if ln.unit_id == "flow"]
    assert flow_lines
    assert all(ln.rect.y1 <= 140.5 for ln in flow_lines)


def test_fit_typeset_shrinks_to_fit_single_frame() -> None:
    frame = Frame("f", 1, 0, Rect(40, 60, 240, 100), 1, ["b"])
    layout = _layout([frame])
    unit = _unit("u", "医疗影像分析很重要，artificial intelligence " * 4, fs=10.0)
    result = fit_typeset([unit], layout, ApproxMeasurer(), scales=(1.0, 0.95, 0.9, 0.85, 0.8, 0.75, 0.7, 0.65))
    assert result.scale < 1.0
    assert not result.overflow
    assert result.lines
    assert all(ln.rect.y1 <= frame.rect.y1 + 0.6 for ln in result.lines)


def test_typeset_adds_extension_page_when_allowed() -> None:
    frame = Frame("f", 1, 0, Rect(40, 60, 240, 90), 1, ["b"])
    layout = _layout([frame])
    unit = _unit("u", "long text " * 120, fs=10.0)
    result = typeset_units([unit], layout, ApproxMeasurer(), allow_extension=True)
    assert not result.overflow
    assert result.extension_pages
    ext_page = result.extension_pages[0]
    assert ext_page == 2
    ext_lines = [ln for ln in result.lines if ln.page == ext_page]
    assert ext_lines
    # first frame on extension page is column 0
    assert all(ln.rect.x0 == 40.0 for ln in ext_lines)


def test_anchor_unit_shrinks_inside_its_region() -> None:
    from paperforge_trans.models import Block

    title_frame = Frame("title", 1, -1, Rect(40, 60, 400, 95), 1, ["b_title"])
    layout = _layout([title_frame])
    layout.blocks = [
        Block("b_title", 1, "paper_title", "A", Rect(40, 60, 400, 95), 1, font_size=24.0)
    ]
    unit = _unit(
        "title",
        "一个很长很长的中文标题，用于测试标题区域的自动缩放排版是否生效，不能溢出区域",
        role="paper_title",
        kind="title",
        fs=24.0,
    )
    result = typeset_units([unit], layout, ApproxMeasurer(), allow_extension=False)
    assert not result.overflow
    lines = [ln for ln in result.lines if ln.unit_id == "title"]
    assert len(lines) >= 2
    assert all(ln.rect.y1 <= 95.6 for ln in lines)
    assert lines[0].font_size < 24.0
