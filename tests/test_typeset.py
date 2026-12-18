import pytest

from paperforge_trans.models import Frame, LayoutSkeleton, Rect, TranslationUnit
from paperforge_trans.typeset import (
    ApproxMeasurer,
    fit_typeset,
    resolve_font_path,
    typeset_units,
    wrap_text,
)


def test_bundled_font_directory_precedes_system_candidates(tmp_path, monkeypatch):
    fonts = tmp_path / "fonts"
    fonts.mkdir()
    serif = fonts / "NotoSerifSC-VF.ttf"
    serif.touch()
    monkeypatch.setenv("PAPERFORGE_TRANS_FONT_DIR", str(fonts))
    assert resolve_font_path() == serif


def test_missing_bundled_font_directory_is_ignored(tmp_path, monkeypatch):
    monkeypatch.setenv("PAPERFORGE_TRANS_FONT_DIR", str(tmp_path / "missing"))
    from paperforge_trans.typeset import _bundled_font_dirs

    assert tmp_path / "missing" not in _bundled_font_dirs()


def test_latin_bundled_font_fallback(tmp_path, monkeypatch):
    fonts = tmp_path / "fonts"
    fonts.mkdir()
    font = fonts / "DejaVuSans.ttf"
    font.touch()
    monkeypatch.setenv("PAPERFORGE_TRANS_FONT_DIR", str(fonts))
    from paperforge_trans.typeset import _latin_candidates

    assert _latin_candidates()[0] == font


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


def test_cjk_typography_sets_indent_leading_and_style() -> None:
    from paperforge_trans.models import Block

    frame = Frame("f", 1, 0, Rect(40, 40, 300, 500), 1, ["b1"])
    layout = _layout([frame])
    layout.blocks = [
        Block("b1", 1, "body_paragraph", "正文", Rect(40, 40, 300, 500), 1, font_size=8.2)
    ]
    text = "医学图像分割是临床应用的关键组成部分，" * 12
    unit = _unit("u1", text, fs=8.2)
    result = typeset_units([unit], layout, ApproxMeasurer(), cjk=True)
    lines = [ln for ln in result.lines if ln.unit_id == "u1"]
    assert lines
    assert all(ln.style == "body" for ln in lines)
    # CJK body floor (9pt) and 1.5x leading
    body_fs = lines[0].font_size
    assert body_fs >= 9.0 - 1e-6
    assert abs(lines[0].rect.height - body_fs * 1.5) < 0.01
    # First line has a 2-character indent; following lines start at frame edge.
    assert abs(lines[0].rect.x0 - (frame.rect.x0 + 2 * body_fs)) < 0.01
    assert lines[1].rect.x0 == frame.rect.x0
    assert lines[1].rect.y0 - lines[0].rect.y0 == pytest.approx(body_fs * 1.5, abs=0.01)


def test_rich_sup_sub_markup_is_measured_and_not_split() -> None:
    measurer = ApproxMeasurer()
    plain = measurer.width("models", 10.0)
    rich = measurer.width("models<sup>2</sup>", 10.0)
    assert rich > plain
    lines = wrap_text("deep models<sup>2,3</sup> achieve results", 100.0, 10.0, measurer)
    joined = " ".join(lines)
    assert "<sup>2,3</sup>" in joined
    assert joined.count("<sup>") == 1 and joined.count("</sup>") == 1


def test_multi_frame_caption_flows_across_column_chain() -> None:
    from paperforge_trans.models import Block

    left = Frame("cap_l", 1, 0, Rect(40, 500, 290, 560), 1, ["c1"])
    right = Frame("cap_r", 1, 1, Rect(310, 500, 560, 560), 2, ["c2"])
    layout = _layout([left, right])
    layout.blocks = [
        Block("c1", 1, "figure_caption", "Fig. 1 | caption", Rect(40, 500, 290, 560), 1, font_size=8.0, owner_id="fig1"),
        Block("c2", 1, "figure_caption", "continued", Rect(310, 500, 560, 560), 2, font_size=8.0, owner_id="fig1"),
    ]
    unit = TranslationUnit(
        unit_id="cap",
        kind="caption",
        role="figure_caption",
        text="Fig. 1 | 图注第一列延续，图注第二列继续排版。" * 6,
        block_ids=["c1", "c2"],
        font_size=8.0,
        target_text="图1 | 图注第一列内容继续，第二列承接同一段图注文字。" * 8,
    )
    result = typeset_units([unit], layout, ApproxMeasurer(), cjk=True)
    lines = [ln for ln in result.lines if ln.unit_id == "cap"]
    assert not result.overflow
    assert lines
    assert any(ln.rect.x0 == left.rect.x0 for ln in lines)
    assert any(ln.rect.x0 == right.rect.x0 for ln in lines)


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


def test_flow_units_start_at_their_own_pocr_slot_across_pages() -> None:
    from paperforge_trans.models import Block

    page1 = Frame("f1", 1, 0, Rect(40, 60, 280, 160), 1, ["b1"])
    page2 = Frame("f2", 2, 0, Rect(40, 60, 280, 160), 2, ["b2"])
    layout = _layout([page1, page2], page_count=2)
    layout.blocks = [
        Block("b1", 1, "body_paragraph", "Page one.", Rect(40, 60, 280, 160), 1, font_size=10),
        Block("b2", 2, "body_paragraph", "Page two.", Rect(40, 60, 280, 160), 2, font_size=10),
    ]
    u1 = TranslationUnit("u1", "paragraph", "body_paragraph", "Page one.", ["b1"], target_text="第一页。")
    u2 = TranslationUnit("u2", "paragraph", "body_paragraph", "Page two.", ["b2"], target_text="第二页。")
    result = typeset_units([u1, u2], layout, ApproxMeasurer())
    assert [ln.page for ln in result.lines if ln.unit_id == "u1"] == [1]
    assert [ln.page for ln in result.lines if ln.unit_id == "u2"] == [2]


def test_flow_frames_do_not_merge_across_columns() -> None:
    from paperforge_trans.models import Block

    full = Frame("full", 1, 0, Rect(40, 60, 560, 120), 1, ["b_u0"])
    left = Frame("left", 1, 0, Rect(40, 130, 280, 250), 2, ["b_u1"])
    right = Frame("right", 1, 0, Rect(310, 130, 560, 250), 3, ["b_u2"])
    layout = _layout([full, left, right])
    layout.blocks = [
        Block("b_u0", 1, "body_paragraph", "full", Rect(40, 60, 560, 120), 1, font_size=10),
        Block("b_u1", 1, "body_paragraph", "left", Rect(40, 130, 280, 250), 2, font_size=10),
        Block("b_u2", 1, "body_paragraph", "right", Rect(310, 130, 560, 250), 3, font_size=10),
    ]
    u0 = _unit("u0", "short full width paragraph")
    u1 = _unit("u1", "左栏正文内容需要保持在左栏中。" * 3)
    u2 = _unit("u2", "右栏正文内容需要保持在右栏中排版。")
    result = typeset_units([u0, u1, u2], layout, ApproxMeasurer())
    left_lines = [ln for ln in result.lines if ln.unit_id == "u1"]
    right_lines = [ln for ln in result.lines if ln.unit_id == "u2"]
    assert left_lines and all(ln.rect.x1 <= 280.6 for ln in left_lines)
    assert right_lines and all(ln.rect.x0 >= 309.4 for ln in right_lines)
