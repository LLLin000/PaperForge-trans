import importlib.util
import json
from pathlib import Path

SCRIPT = Path(__file__).parents[1] / "scripts" / "compare_layout.py"
SPEC = importlib.util.spec_from_file_location("compare_layout", SCRIPT)
assert SPEC and SPEC.loader
compare_layout = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(compare_layout)
compare_roots = compare_layout.compare_roots
human_report = compare_layout.human_report


def _write_output(root: Path, paper: str, *, units, line_boxes, extension_pages=None) -> None:
    output = root / paper
    output.mkdir(parents=True)
    lines_by_unit = {}
    for unit_id, bbox, page in line_boxes:
        lines_by_unit.setdefault(unit_id, []).append({"bbox": bbox, "page": page, "text": "line"})
    translation = {
        "doc_id": paper,
        "frames": [{"frame_id": "f1"}],
        "floats": [{"float_id": "float1"}],
        "units": [
            {
                "unit_id": unit_id,
                "source_text": source,
                "target_text": target,
                "placed_lines": lines_by_unit.get(unit_id, []),
            }
            for unit_id, source, target in units
        ],
        "warnings": ["warn"],
        "overflow": bool(extension_pages),
        "extension_pages": extension_pages or [],
        "layout_scale": 0.8,
    }
    (output / "translation.json").write_text(json.dumps(translation), encoding="utf-8")
    layout = {"page_count": 1, "page_sizes": {"1": [100, 100]}}
    (output / "layout.json").write_text(json.dumps(layout), encoding="utf-8")


def test_compares_artifact_counts_text_and_line_geometry(tmp_path: Path) -> None:
    baseline, new = tmp_path / "baseline", tmp_path / "new"
    baseline.mkdir()
    new.mkdir()
    _write_output(
        baseline,
        "paper",
        units=[("u1", "source", "target"), ("u2", "gone", "old")],
        line_boxes=[("u1", [1, 1, 10, 10], 1)],
    )
    _write_output(
        new,
        "paper",
        units=[("u1", "edited source", "edited target"), ("u3", "added", "new")],
        line_boxes=[
            ("u1", [5, 5, 15, 15], 1),
            ("u3", [10, 10, 110, 110], 1),
        ],
        extension_pages=[2],
    )

    [summary] = compare_roots(baseline, new)

    assert summary["missing_unit_ids"] == ["u2"]
    assert summary["extra_unit_ids"] == ["u3"]
    assert summary["text_differences"] == {
        "u1": {
            "source_text": {"baseline": "source", "new": "edited source"},
            "target_text": {"baseline": "target", "new": "edited target"},
        }
    }
    assert summary["baseline"]["placed_line_count"] == 1
    assert summary["new"]["page_count"] == 2
    assert summary["new"]["extension_pages"] == [2]
    assert summary["new"]["bbox_bounds"] == {
        "min_x": 5,
        "min_y": 5,
        "max_x": 110,
        "max_y": 110,
    }
    assert summary["new"]["lines_outside_page_bounds"] == 1
    assert summary["new"]["overlapping_line_bbox_pairs"] == 1
    assert "missing/extra units: 1/1" in human_report([summary])


def test_reports_papers_missing_from_either_root(tmp_path: Path) -> None:
    baseline, new = tmp_path / "baseline", tmp_path / "new"
    baseline.mkdir()
    new.mkdir()
    _write_output(baseline, "old-paper", units=[], line_boxes=[])
    _write_output(new, "new-paper", units=[], line_boxes=[])

    assert compare_roots(baseline, new) == [
        {"paper": "new-paper", "missing_from": "baseline"},
        {"paper": "old-paper", "missing_from": "new"},
    ]
