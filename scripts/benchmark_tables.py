#!/usr/bin/env python3
"""Benchmark robust table structure recovery across a PaperForge vault.

Reads existing PaperForge-ocr bundles in ``<library>/.paperforge/ocr/*`` and
their source PDFs.  For every table it parses OCR HTML, reconstructs cell
geometry from POCR PDF words/spans/vector rules, and records confidence and
failure reasons.  No OCR or network calls are made.

Usage:
    python scripts/benchmark_tables.py --library D:/L/OB/Literature-hub \
        --json .tmp/table_robustness.json
"""

from __future__ import annotations

import argparse
import collections
import json
import statistics
import time
from pathlib import Path
from typing import Any

from paperforge_trans.tables import (
    TableAsset,
    extract_page_evidence,
    fit_table_grid,
    load_table_assets,
    match_tokens,
    parse_table_html,
)


def resolve_pdf(vault: Path, meta: dict[str, Any]) -> Path | None:
    source = str(meta.get("source_pdf") or "").strip()
    if not source:
        return None
    if source.startswith("[[") and source.endswith("]]"):
        source = source[2:-2].strip()
    source = source.replace("\\", "/")
    candidates: list[Path] = []
    if source.startswith("storage:"):
        candidates.append(vault / "System" / "Zotero" / "storage" / source[len("storage:") :])
    else:
        candidates.append(Path(source))
        candidates.append(vault / source)
        if "/storage/" in source:
            candidates.append(vault / "System" / "Zotero" / "storage" / source.split("/storage/", 1)[1])
    for candidate in candidates:
        if candidate.is_file():
            return candidate
    return None


def table_feature_bucket(grid, asset: TableAsset, fit) -> list[str]:
    tags: list[str] = []
    if any(c.rowspan > 1 or c.colspan > 1 for c in grid.cells):
        tags.append("merged")
    if "$" in asset.html or "\\" in asset.html:
        tags.append("math")
    if grid.rows >= 20:
        tags.append("tall")
    if grid.cols >= 8:
        tags.append("wide")
    if "rotated" in fit.method:
        tags.append("rotated_text")
    if grid.rows > 1 and any(c.colspan == grid.cols for c in grid.cells):
        tags.append("full_row")
    if asset.caption and "cont" in asset.caption.lower():
        tags.append("continuation")
    return tags


def classify(fit, grid, word_count: int) -> str:
    if grid.rows == 0 or grid.cols == 0:
        return "empty_grid"
    if fit.method == "geometry-only":
        return "ok_geometry"
    if word_count == 0 or any("no PDF words" in w for w in fit.warnings):
        return "no_text_layer"
    ratio = fit.matched_tokens / max(1, fit.total_cell_tokens)
    if ratio >= 0.75:
        return "ok"
    if ratio >= 0.45:
        return "weak"
    return "failed"


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--library",
        default="D:/L/OB/Literature-hub",
        help="PaperForge vault root containing .paperforge/ocr bundles",
    )
    parser.add_argument("--ocr-root", default="", help="Override OCR bundles directory")
    parser.add_argument("--json", default="", help="Write per-table JSON report")
    parser.add_argument("--limit", type=int, default=0, help="Limit bundles (debug)")
    args = parser.parse_args()

    vault = Path(args.library)
    ocr_root = Path(args.ocr_root) if args.ocr_root else vault / ".paperforge" / "ocr"
    if not ocr_root.is_dir():
        print(f"OCR root not found: {ocr_root}")
        return 2

    rows: list[dict[str, Any]] = []
    totals: collections.Counter[str] = collections.Counter()
    by_bucket: dict[str, collections.Counter[str]] = collections.defaultdict(
        collections.Counter
    )
    ratios: list[float] = []
    fit_ms: list[float] = []
    source_counts: collections.Counter[str] = collections.Counter()
    failure_samples: dict[str, list[dict[str, Any]]] = collections.defaultdict(list)

    bundles = sorted(p for p in ocr_root.iterdir() if (p / ".pfocr-bundle").is_dir())
    if args.limit:
        bundles = bundles[: args.limit]

    started_all = time.perf_counter()
    for bi, bundle in enumerate(bundles, 1):
        meta_path = bundle / "meta.json"
        meta = {}
        if meta_path.is_file():
            try:
                meta = json.loads(meta_path.read_text(encoding="utf-8"))
            except Exception:
                meta = {}
        pdf = resolve_pdf(vault, meta)
        bundle_root = bundle / ".pfocr-bundle"
        evidence_map: dict[int, dict[str, list[dict[str, Any]]]] = {}
        ev_path = bundle_root / "evidence" / "document_evidence.json"
        if ev_path.is_file():
            try:
                ev_doc = json.loads(ev_path.read_text(encoding="utf-8"))
                for ep in ev_doc.get("pages") or []:
                    evidence_map[int(ep.get("page") or 0)] = dict(ep.get("spans_by_block") or {})
            except Exception:
                evidence_map = {}
        try:
            assets = load_table_assets(bundle_root, pdf)
        except Exception as exc:
            totals["bundle_error"] += 1
            failure_samples["bundle_error"].append({"bundle": bundle.name, "error": str(exc)[:200]})
            continue
        if not assets:
            continue
        evidence_cache: dict[int, Any] = {}
        for asset in assets:
            total_tokens = 0
            grid = parse_table_html(asset.html)
            total_tokens = sum(len(match_tokens(c.text)) for c in grid.cells)
            rec: dict[str, Any] = {
                "bundle": bundle.name,
                "table_id": asset.table_id,
                "source": asset.source,
                "page": asset.page,
                "rows": grid.rows,
                "cols": grid.cols,
                "cells": len(grid.cells),
                "tokens": total_tokens,
                "caption": asset.caption[:120],
            }
            source_counts[asset.source] += 1
            if pdf is None:
                rec.update({"status": "no_pdf", "method": "", "ratio": 0.0})
                totals["no_pdf"] += 1
                rows.append(rec)
                if len(failure_samples["no_pdf"]) < 5:
                    failure_samples["no_pdf"].append(rec)
                continue
            if asset.page not in evidence_cache:
                try:
                    evidence_cache[asset.page] = extract_page_evidence(pdf, asset.page)
                except Exception as exc:
                    evidence_cache[asset.page] = None
                    rec["evidence_error"] = str(exc)[:160]
            ev = evidence_cache[asset.page]
            if ev is None:
                rec.update({"status": "pdf_error", "method": "", "ratio": 0.0})
                totals["pdf_error"] += 1
                rows.append(rec)
                continue
            word_count = sum(
                1
                for w in ev.words
                if asset.bbox.x0 - 1.5 <= w.rect.center_x <= asset.bbox.x1 + 1.5
                and asset.bbox.y0 - 1.5 <= w.rect.center_y <= asset.bbox.y1 + 1.5
            )
            spans_page = evidence_map.get(asset.page) or {}
            restrict_texts: list[str] | None = None
            if asset.table_id in spans_page:
                restrict_texts = [
                    str(s.get("text") or "")
                    for s in (spans_page.get(asset.table_id) or [])
                    if str(s.get("text") or "").strip()
                ]
            elif f"p{asset.page}_{asset.table_id}" in spans_page:
                restrict_texts = [
                    str(s.get("text") or "")
                    for s in (spans_page.get(f"p{asset.page}_{asset.table_id}") or [])
                    if str(s.get("text") or "").strip()
                ]
            t0 = time.perf_counter()
            try:
                fit = fit_table_grid(grid, asset.bbox, ev, restrict_texts=restrict_texts)
            except Exception as exc:
                fit_ms.append((time.perf_counter() - t0) * 1000)
                totals["fit_exception"] += 1
                rec.update({"status": "fit_exception", "error": str(exc)[:200]})
                rows.append(rec)
                if len(failure_samples["fit_exception"]) < 8:
                    failure_samples["fit_exception"].append(rec)
                continue
            ms = (time.perf_counter() - t0) * 1000
            fit_ms.append(ms)
            ratio = (
                fit.matched_tokens / max(1, fit.total_cell_tokens)
                if fit.method != "geometry-only"
                else 1.0
            )
            ratios.append(ratio)
            status = classify(fit, grid, word_count)
            tags = table_feature_bucket(grid, asset, fit)
            rec.update(
                {
                    "status": status,
                    "method": fit.method,
                    "ratio": round(ratio, 4),
                    "words": word_count,
                    "matched": fit.matched_tokens,
                    "tokens": fit.total_cell_tokens,
                    "ms": round(ms, 2),
                    "tags": tags,
                    "warnings": fit.warnings,
                    "bbox": [round(v, 1) for v in asset.bbox.to_list()],
                    "col_bounds": [round(v, 1) for v in fit.col_bounds],
                    "row_bounds": [round(v, 1) for v in fit.row_bounds],
                }
            )
            totals[status] += 1
            for tag in tags:
                by_bucket[tag][status] += 1
            rows.append(rec)
            if status in ("failed", "weak", "no_text_layer", "empty_grid") and len(
                failure_samples[status]
            ) < 12:
                failure_samples[status].append(rec)
        if bi % 100 == 0:
            print(f"  processed {bi}/{len(bundles)} bundles, {len(rows)} tables", flush=True)

    elapsed = time.perf_counter() - started_all
    summary = {
        "bundles_processed": len(bundles),
        "tables": len(rows),
        "sources": dict(source_counts),
        "status": dict(totals),
        "ratio_median": round(statistics.median(ratios), 3) if ratios else None,
        "ratio_p25": round(statistics.quantiles(ratios, n=4)[0], 3) if len(ratios) >= 4 else None,
        "ratio_p10": round(statistics.quantiles(ratios, n=10)[0], 3) if len(ratios) >= 10 else None,
        "fit_ms_median": round(statistics.median(fit_ms), 2) if fit_ms else None,
        "fit_ms_p95": round(statistics.quantiles(fit_ms, n=20)[18], 2) if len(fit_ms) >= 20 else None,
        "elapsed_s": round(elapsed, 1),
        "by_bucket": {k: dict(v) for k, v in sorted(by_bucket.items())},
    }
    print(json.dumps(summary, ensure_ascii=False, indent=2))
    if args.json:
        out = Path(args.json)
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(
            json.dumps(
                {"summary": summary, "tables": rows, "failure_samples": failure_samples},
                ensure_ascii=False,
                indent=1,
            )
            + "\n",
            encoding="utf-8",
        )
        print(f"wrote {out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
