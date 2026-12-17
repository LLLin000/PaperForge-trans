#!/usr/bin/env python3
"""Compare PaperForge translation artifacts from two output roots."""

from __future__ import annotations

import argparse
import json
import sys
from itertools import combinations
from pathlib import Path
from typing import Any

OVERLAP_AREA_THRESHOLD = 1.0


def _load(path: Path) -> dict[str, Any]:
    with path.open(encoding="utf-8") as file:
        return json.load(file)


def _units(payload: dict[str, Any]) -> dict[str, dict[str, Any]]:
    return {
        str(unit["unit_id"]): unit
        for unit in payload.get("units", [])
        if isinstance(unit, dict) and unit.get("unit_id") is not None
    }


def _lines(units: dict[str, dict[str, Any]]) -> list[dict[str, Any]]:
    return [
        line
        for unit in units.values()
        for line in unit.get("placed_lines", [])
        if isinstance(line, dict) and _valid_bbox(line.get("bbox"))
    ]


def _valid_bbox(bbox: Any) -> bool:
    return (
        isinstance(bbox, list)
        and len(bbox) == 4
        and all(isinstance(value, (int, float)) for value in bbox)
    )


def _bounds(lines: list[dict[str, Any]]) -> dict[str, float] | None:
    if not lines:
        return None
    boxes = [line["bbox"] for line in lines]
    return {
        "min_x": min(box[0] for box in boxes),
        "min_y": min(box[1] for box in boxes),
        "max_x": max(box[2] for box in boxes),
        "max_y": max(box[3] for box in boxes),
    }


def _page_sizes(layout: dict[str, Any]) -> dict[int, tuple[float, float]]:
    sizes = layout.get("page_sizes", {})
    return {
        int(page): (float(size[0]), float(size[1]))
        for page, size in sizes.items()
        if isinstance(size, list) and len(size) == 2
    }


def _geometry(lines: list[dict[str, Any]], sizes: dict[int, tuple[float, float]]) -> tuple[int, int]:
    outside = 0
    overlaps = 0
    for line in lines:
        page = int(line.get("page", 1))
        bbox = line["bbox"]
        if page in sizes:
            width, height = sizes[page]
            if bbox[0] < 0 or bbox[1] < 0 or bbox[2] > width or bbox[3] > height:
                outside += 1

    # ponytail: O(n²) pair scan; adequate for per-paper line counts, use a sweep line if it becomes slow.
    for first, second in combinations(lines, 2):
        if first.get("page", 1) != second.get("page", 1):
            continue
        a, b = first["bbox"], second["bbox"]
        area = max(0, min(a[2], b[2]) - max(a[0], b[0])) * max(
            0, min(a[3], b[3]) - max(a[1], b[1])
        )
        if area > OVERLAP_AREA_THRESHOLD:
            overlaps += 1
    return outside, overlaps


def _paper_summary(baseline_dir: Path, new_dir: Path, paper: str) -> dict[str, Any]:
    baseline = _load(baseline_dir / paper / "translation.json")
    new = _load(new_dir / paper / "translation.json")
    baseline_layout = _load(baseline_dir / paper / "layout.json")
    new_layout = _load(new_dir / paper / "layout.json")
    baseline_units, new_units = _units(baseline), _units(new)
    baseline_lines, new_lines = _lines(baseline_units), _lines(new_units)

    differences = {}
    for unit_id in sorted(baseline_units.keys() & new_units.keys()):
        old, current = baseline_units[unit_id], new_units[unit_id]
        changed = {
            key: {"baseline": old.get(key), "new": current.get(key)}
            for key in ("source_text", "target_text")
            if old.get(key) != current.get(key)
        }
        if changed:
            differences[unit_id] = changed

    baseline_outside, baseline_overlaps = _geometry(
        baseline_lines, _page_sizes(baseline_layout)
    )
    outside, overlaps = _geometry(new_lines, _page_sizes(new_layout))
    return {
        "paper": paper,
        "baseline": {
            "frames": len(baseline.get("frames", [])),
            "units": len(baseline_units),
            "floats": len(baseline.get("floats", [])),
            "warnings": baseline.get("warnings", []),
            "overflow": baseline.get("overflow", False),
            "extension_pages": baseline.get("extension_pages", []),
            "layout_scale": baseline.get("layout_scale"),
            "placed_line_count": len(baseline_lines),
            "page_count": baseline_layout.get("page_count", len(_page_sizes(baseline_layout)))
            + len(baseline.get("extension_pages", [])),
            "bbox_bounds": _bounds(baseline_lines),
            "lines_outside_page_bounds": baseline_outside,
            "overlapping_line_bbox_pairs": baseline_overlaps,
        },
        "new": {
            "frames": len(new.get("frames", [])),
            "units": len(new_units),
            "floats": len(new.get("floats", [])),
            "warnings": new.get("warnings", []),
            "overflow": new.get("overflow", False),
            "extension_pages": new.get("extension_pages", []),
            "layout_scale": new.get("layout_scale"),
            "placed_line_count": len(new_lines),
            "page_count": new_layout.get("page_count", len(_page_sizes(new_layout)))
            + len(new.get("extension_pages", [])),
            "bbox_bounds": _bounds(new_lines),
            "lines_outside_page_bounds": outside,
            "overlapping_line_bbox_pairs": overlaps,
        },
        "missing_unit_ids": sorted(baseline_units.keys() - new_units.keys()),
        "extra_unit_ids": sorted(new_units.keys() - baseline_units.keys()),
        "text_differences": differences,
    }


def compare_roots(baseline_dir: Path, new_dir: Path) -> list[dict[str, Any]]:
    baseline_papers = {path.name for path in baseline_dir.iterdir() if path.is_dir()}
    new_papers = {path.name for path in new_dir.iterdir() if path.is_dir()}
    summaries = []
    for paper in sorted(baseline_papers | new_papers):
        baseline_exists = (baseline_dir / paper / "translation.json").is_file()
        new_exists = (new_dir / paper / "translation.json").is_file()
        if not (baseline_exists and new_exists):
            summaries.append({"paper": paper, "missing_from": "new" if baseline_exists else "baseline"})
            continue
        summaries.append(_paper_summary(baseline_dir, new_dir, paper))
    return summaries


def human_report(summaries: list[dict[str, Any]]) -> str:
    rows = ["Layout comparison"]
    for summary in summaries:
        paper = summary["paper"]
        if "missing_from" in summary:
            rows.append(f"\n{paper}: missing from {summary['missing_from']} output")
            continue
        old, new = summary["baseline"], summary["new"]
        rows.extend(
            [
                f"\n{paper}",
                f"  pages: {old['page_count']} -> {new['page_count']}; "
                f"frames: {old['frames']} -> {new['frames']}; units: {old['units']} -> {new['units']}; "
                f"floats: {old['floats']} -> {new['floats']}",
                f"  placed lines: {old['placed_line_count']} -> {new['placed_line_count']}; "
                f"outside page: {old['lines_outside_page_bounds']} -> "
                f"{new['lines_outside_page_bounds']}; overlapping bbox pairs: "
                f"{old['overlapping_line_bbox_pairs']} -> {new['overlapping_line_bbox_pairs']}",
                f"  missing/extra units: {len(summary['missing_unit_ids'])}/{len(summary['extra_unit_ids'])}; "
                f"text differences: {len(summary['text_differences'])}",
                f"  warnings: {len(old['warnings'])} -> {len(new['warnings'])}; "
                f"overflow: {old['overflow']} -> {new['overflow']}; "
                f"layout scale: {old['layout_scale']} -> {new['layout_scale']}",
            ]
        )
    return "\n".join(rows)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", required=True, type=Path)
    parser.add_argument("--new", required=True, type=Path)
    parser.add_argument("--json-out", type=Path, help="write JSON summary here (otherwise print JSON to stdout)")
    args = parser.parse_args()
    summaries = compare_roots(args.baseline, args.new)
    print(human_report(summaries), file=sys.stderr)
    rendered = json.dumps(summaries, ensure_ascii=False, indent=2) + "\n"
    if args.json_out:
        args.json_out.write_text(rendered, encoding="utf-8")
    else:
        sys.stdout.write(rendered)


if __name__ == "__main__":
    main()
