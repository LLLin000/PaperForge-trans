# PaperForge-trans benchmark

Formal multi-document benchmark for the POCR-inherited slot layout pipeline.

## Cases

`cases.json` lists four real PaperForge-ocr bundles (paths are relative to the
repository root):

- `real_attention` — NeurIPS two-column, formula-heavy, figure
- `real_medsam` — Nature Communications two-column, large figure, footnotes
- `real_swin` — CVPR two-column, formula-heavy, figures
- `real_af2` — Nature two-column, multi-figure, long captions, backmatter

The runner also generates synthetic adversarial cases under `<out>/synthetic/`:

- three-column layout
- colored page background (detects white-cover mismatch)
- mixed portrait/landscape page sizes
- cross-page caption continuation
- table + formula obstacles
- rotated PDF page

## Run

```bash
# Fast, deterministic structural run (no translation API)
python benchmarks/run_benchmark.py --out .tmp_benchmark --provider mock

# Real local translation
python benchmarks/run_benchmark.py --out .tmp_benchmark_ollama \
  --provider ollama --model hy-mt2-translate:latest
```

Useful flags: `--cases id1,id2`, `--no-synthetic`, `--resume`, `--dpi 72`.

Outputs:

- `<out>/report.md` — human-readable summary and per-case issues
- `<out>/results.json` — full metrics
- `<out>/<case>/translation.json`, `layout.json`, `translated.pdf`
- `<out>/<case>/previews/page_*.png` and `contact_sheet.png`

## Metrics

For every case the benchmark records:

- pipeline status, timing by stage and total
- page count source → output, continuation pages, global layout scale, overflow
- units, frames, floats, placed lines, warnings
- geometry: lines outside page, overlapping line pairs, line/float overlaps,
  line/fixed-block overlaps, lines outside frames, anchor lines outside their
  POCR frame
- visual: near-blank pages by ink ratio, translated blocks sitting on non-white
  source backgrounds
- PDF text extraction: source/target text still extractable (phase-1 overlay
  leaves source glyphs in the content stream)
- fonts: style counts, median font sizes by style and heading level
- title presence and source page rotations

Issues are derived from these metrics with stable codes; see `_detect_issues` in
`run_benchmark.py`. Known phase-1 limitations (`source_text_extractable`,
colored-background covers, rotated-page geometry) are reported rather than
hidden.
