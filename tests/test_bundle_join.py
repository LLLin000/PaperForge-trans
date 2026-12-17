from paperforge_trans.bundle import _join_spans


def _span(text: str, x0: float, x1: float, y0: float, y1: float, size: float = 8.2) -> dict:
    return {
        "text": text,
        "size": size,
        "bbox": {"space": "pdf_user", "x0": x0, "x1": x1, "y0": y0, "y1": y1},
    }


def test_join_spans_orders_superscript_by_x_and_joins_ligatures() -> None:
    spans = [
        _span("disease", 10.0, 50.0, 100.0, 108.0),
        _span("2", 50.3, 52.0, 99.0, 103.0, size=5.0),
        _span(". Next", 52.5, 80.0, 100.0, 108.0),
        _span("signi", 10.0, 30.0, 120.0, 128.0),
        _span("fi", 30.7, 34.7, 120.0, 128.0),
        _span("cant", 35.4, 60.0, 120.0, 128.0),
    ]
    text, _rect, size = _join_spans(spans)
    assert "disease<sup>2</sup>. Next" in text
    assert "significant" in text
    assert "signi fi" not in text
    assert size is not None and abs(size - 8.2) < 0.1


def test_join_spans_groups_adjacent_superscript_markers() -> None:
    spans = [
        _span("models", 10.0, 40.0, 100.0, 108.0),
        _span("2", 40.4, 42.4, 99.0, 103.0, size=5.0),
        _span(",", 42.7, 44.0, 101.0, 103.0, size=5.0),
        _span("3", 44.3, 46.3, 99.0, 103.0, size=5.0),
        _span(".", 46.6, 47.5, 100.0, 108.0),
    ]
    text, _rect, _size = _join_spans(spans)
    assert "models<sup>2,3</sup>." in text


def test_join_spans_handles_soft_hyphen_line_break_and_weighted_size() -> None:
    spans = [
        _span("accurate seg\x02", 10.0, 90.0, 100.0, 108.0),
        _span("mentation is essential", 10.0, 90.0, 111.0, 119.0),
        _span("1", 90.3, 92.0, 109.5, 113.5, size=4.9),
    ]
    text, _rect, size = _join_spans(spans)
    assert "segmentation" in text
    assert "seg mentation" not in text
    assert "<sup>1</sup>" in text
    assert size is not None and size >= 8.0
