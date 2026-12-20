# PaperForge-trans benchmark results

> **Historical snapshot notice:** The tables and metrics below are a historical **2026-12-18 Python 3.13 reference-implementation snapshot** run on 4 `PaddleOCR-VL-1.6` cache bundles (`../PaperForge-ocr/build/promo_cache/`). They do **not** reflect the current **Rust v0.1.4** engine (`rust/`) or `PaperForge-ocr v0.1.6`.

Run date: 2026-12-18. Environment: Windows, Python 3.13, local Ollama
`hy-mt2-translate:latest`; real bundles from
`../PaperForge-ocr/build/promo_cache/`.

Commands:

```bash
python benchmarks/run_benchmark.py --out .tmp_benchmark_ollama \
  --provider ollama --model hy-mt2-translate:latest --no-synthetic

python benchmarks/run_benchmark.py --out .tmp_benchmark_mock --provider mock
```

Full machine-readable results and contact sheets are in
`.tmp_benchmark_ollama/` and `.tmp_benchmark_mock/` (ignored by git).

## Real papers (Ollama, en→zh)

| Case | Pages | Scale | Units | Lines | Overflow | Line overlap | Float overlap | Outside frame | Blank pages | Time |
|---|---:|---:|---:|---:|---|---:|---:|---:|---:|---:|
| Attention | 5→5 | 0.91 | 46 | 118 | no | 0 | 0 | 0 | 0 | 86.5 s |
| MedSAM | 4→4 | 0.94 | 22 | 178 | no | 0 | 0 | 0 | 0 | 68.8 s |
| Swin | 4→4 | 0.88 | 44 | 244 | no | 0 | 0 | 0 | 0 | 77.7 s |
| AlphaFold | 5→5 | 0.94 | 35 | 250 | no | 0 | 0 | 0 | 0 | 78.7 s |

All four real papers preserve page count and pass every geometry check:
zero lines outside page, zero overlapping translated line pairs, zero
line/float overlaps, zero lines outside their POCR frames, zero blank pages,
and no overflow. Translation dominates wall time; layout, typesetting and PDF
composition are all under 1 second each.

Observed issues / signals:

- `shrunk_layout` (0.88–0.94): slot capacity still forces a global shrink even
  when the Chinese target is shorter than English. This is the main visual
  quality gap to improve next.
- `source_text_extractable`: the phase-1 overlay leaves original glyphs in the
  content stream; text extraction still finds 44–86% of source units. Visual
  output is covered, but search/copy behavior is affected.
- `translation_fallbacks`: MedSAM had two batch fallbacks, Swin one batch
  fallback, and AlphaFold one output fallback (the heading `Evoformer` stays in
  English rather than being corrupted).
- `no_title_detected`: the Swin sub-PDF bundle starts mid-paper and has no
  `paper_title` block; this is an upstream fixture/bundle property, not a
  typesetting failure.

## Mock structural run

The deterministic MockProvider prefixes translations with `【模拟译文】`, so
text length grows rather than shrinks. All four real papers then add one
continuation page and shrink to 0.85, but still have zero geometry errors.
This is a useful stress case for expansion; real Chinese translations are
shorter and fit in the original pages.

Synthetic adversarial cases:

| Case | Result | Finding |
|---|---|---|
| three-column | pass | 3 columns stay separated; no overlaps |
| colored background | warning | white covers visibly cut holes in colored page background |
| mixed portrait/landscape | pass | page 2 stays landscape and receives its own text |
| cross-page caption | pass | caption owner merge spans page 1→2 without dropping text |
| table + formula | pass | table asset/caption and formula stay fixed; no translated overlap |
| rotated page | warning | non-zero `/Rotate` is not normalized before overlay; visual geometry is wrong |

## Bugs found and fixed while building the benchmark

1. **Flow units did not advance to their own POCR slot.** A short unit on page
   1 could leave page 2 blank because the next unit stayed in page 1's frame.
   Fixed by aligning each flow unit to its first POCR block frame before
   placement.
2. **Footnotes from two columns were merged into one full-width anchor frame.**
   In Swin this overlapped the right-column body frame. Footnotes are now
   grouped per horizontal band/column, and cross-column footnotes are not
   merged into one unit.

Both fixes have regression tests in `tests/test_typeset.py` and
`tests/test_slot_layout.py`.

## Recommended next steps

1. Reduce global shrink by allowing per-slot font compensation or a modest
   continuation-frame policy instead of shrinking the whole document.
2. Normalize rotated pages and CropBox/MediaBox geometry before composition.
3. Sample source page background per translated block and use the sampled
   color for cover rectangles instead of always painting white.
4. Implement phase-2 content-stream text removal so source text is not
   extractable from the output PDF.
5. Add more real papers (especially single-column, scanned, table-heavy,
   rotated, and non-English source) to `benchmarks/cases.json`.
