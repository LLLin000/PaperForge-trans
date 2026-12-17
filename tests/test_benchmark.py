import importlib.util
import sys
from pathlib import Path

_BENCH_PATH = Path(__file__).resolve().parents[1] / "benchmarks" / "run_benchmark.py"
_SPEC = importlib.util.spec_from_file_location("paperforge_benchmark", _BENCH_PATH)
assert _SPEC is not None and _SPEC.loader is not None
benchmark = importlib.util.module_from_spec(_SPEC)
sys.modules[_SPEC.name] = benchmark
_SPEC.loader.exec_module(benchmark)


def test_geometry_metrics_detects_overlap_float_and_outside_frame() -> None:
    layout = {
        "page_count": 1,
        "page_sizes": {"1": [600.0, 800.0]},
        "frames": [{"page": 1, "bbox": [40.0, 40.0, 300.0, 200.0], "block_ids": ["b1"]}],
        "floats": [{"page": 1, "bbox": [100.0, 100.0, 180.0, 160.0], "kind": "figure"}],
        "blocks": [],
    }
    payload = {
        "units": [
            {
                "unit_id": "u1",
                "kind": "paragraph",
                "role": "body_paragraph",
                "block_ids": ["b1"],
                "placed_lines": [
                    {"page": 1, "bbox": [50.0, 50.0, 120.0, 70.0], "text": "ok"},
                    {"page": 1, "bbox": [110.0, 110.0, 150.0, 130.0], "text": "over float"},
                    {"page": 1, "bbox": [400.0, 400.0, 450.0, 420.0], "text": "outside"},
                ],
            }
        ]
    }
    lines = benchmark._iter_lines(payload)
    geometry = benchmark._geometry_metrics(layout, payload, lines)
    assert geometry["line_float_overlaps"] == 1
    assert geometry["lines_outside_frames"] == 1
    assert geometry["lines_outside_page"] == 0


def test_detect_issues_surfaces_rotation_and_source_extraction() -> None:
    issues = benchmark._detect_issues(
        {
            "status": "ok",
            "category": ["real"],
            "title_units": 0,
            "page_rotations": {"1": 90},
            "text": {"extractable_source_ratio": 0.9},
            "geometry": {},
            "visual": {},
        }
    )
    codes = {issue["code"] for issue in issues}
    assert {"no_title_detected", "rotated_page_geometry", "source_text_extractable"} <= codes
