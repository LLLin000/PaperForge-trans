# Robust Table Translation Research

Status: research branch (`research/robust-table-translation`).
Scope: table structure recovery from PaperForge-ocr bundles, measured on a
large private literature corpus. This branch does not yet wire table rendering
into the production compose overlay; it establishes the geometry/confidence
contract that the renderer must consume.

Full state taxonomy and solution/decision matrix:
[`TABLE_STATE_TAXONOMY.md`](TABLE_STATE_TAXONOMY.md).

## 1. Problem

PaddleOCR returns table HTML (`rowspan`/`colspan`, inline LaTeX) but no
per-cell boxes. PaperForge-trans needs cell rectangles in display coordinates
to erase source cell text and place translated text without damaging table
rules, backgrounds, images, or neighbouring body columns.

A table strategy that only trusts OCR HTML or a fixed grid fails on real
journals. The corpus contains:

- hidden running text underneath full-width tables;
- table text rotated 90° inside an unrotated page, and pages with `/Rotate 90`;
- broken PDF font encodings (e.g. `Reaction` text layer decoded as `5HDFWLRQ`);
- merged/multi-row headers, rowspans, colspans, continuation tables;
- duplicated OCR headers, phantom trailing columns, empty HTML tables;
- image-only tables with no cell text layer;
- CJK source tables and decimal/latex-split PDF words.

## 2. Strategy

Implemented in `src/paperforge_trans/tables.py`.

### 2.1 Table discovery

`load_table_assets(bundle_dir, pdf_path)` reads resolved table blocks
(`table_asset`/`table_html`) as authoritative because they keep OCR HTML even
when a later evidence join would overwrite block text. `table_inventory.json`
is a fallback only for real HTML tables the resolved block pass did not expose;
empty inventory candidates are ignored.

### 2.2 HTML normalization

`parse_table_html`:

- parses `rowspan`/`colspan` into a logical grid;
- keeps inline `$...$` LaTeX and rich text;
- merges adjacent identical header cells in the first two rows when OCR
  repeated a merged header label into each covered cell;
- drops a phantom trailing column only when no non-empty cell occupies it;
- tokenizes matching text as letters, decimal numbers, and CJK runs (so split
  PDF decimals such as `1.6` and repeated table values stay comparable).

### 2.3 Hidden-text isolation

PDFs sometimes draw running article text behind a table overlay. Evidence
spans for the table block (`spans_by_block`) give the table's own text. Token
filtering drops content words not belonging to that block while retaining
numbers, punctuation, and short function words; it is applied after checking
rotation so rotated tables still use span geometry. This changed one real
full-width table from 0.22 to 0.97 token agreement.

### 2.4 Geometry recovery

1. **Rotation normalization**
   - Detect vertical content from POCR span directions and single-character
     word fragmentation.
   - Distinguish genuine content rotation from a PageForge `/Rotate 90` page
     (where words are already horizontal in display space).
   - Rotate coordinates into upright space, fit rows/columns, then map cell
     rectangles back to display coordinates and record `rotated:90/180/270`.
   - Fragment-split rotated spans (`v` + `itro`, `resu` + `lts`) are merged
     back into word boxes before token alignment.

2. **Row bands**
   - Use horizontal vector rules as exact row boundaries only when they produce
     exactly the HTML row count and every band is non-degenerate.
   - Otherwise partition visual PDF lines into HTML rows with dynamic
     programming maximizing IDF-weighted token overlap with each row's cell
     text.
   - Use the left-column line geometry as a geometry-only fallback.

3. **Column boundaries**
   - Use vertical vector rules when complete.
   - Otherwise anchor columns from matched header/row cells:
     first two rows plus high-confidence alphabetic cells from later rows
     (needed when rowspans push the first single-span cells into lower rows).
     Repeated numeric data cells are never allowed to anchor columns.
   - Column boundaries come from median gaps between adjacent anchored cells;
     missing boundaries use padding learned from anchored boundaries, then a
     repeated-gap projection.
   - Thin/degenerate columns are repaired from global word gaps.

4. **Cell geometry**
   - Build axis-aligned cell boxes from row/column boundaries respecting
     `rowspan`/`colspan`.

5. **Geometry-only fallback**
   - If token agreement is very low and the text layer contains control/garbled
     glyphs, ignore word text and recover columns from header word clusters and
     rows from rules + leftmost-column line positions. Output is marked
     `geometry-only`.

### 2.5 Confidence contract

`TableFit.warnings` plus the token match ratio drive translation gating:

| Signal | Meaning | Recommended action |
|---|---|---|
| `ratio >= 0.75`, no `no PDF words` | geometry and text agree | translate table |
| `0.45 <= ratio < 0.75` | partial text agreement | review; translate only matched cells or keep original |
| `ratio < 0.45` | structure/text disagreement | keep original table |
| `geometry-only` | garbled text layer, geometric grid recovered | translate using OCR HTML, re-check vertical placement |
| `no PDF words` / image table | no cell text layer | keep original (or future HTML re-render path) |
| `empty-grid` | unusable OCR HTML | keep original |

### 2.6 Translation and render policy (next integration)

The geometry score is not used to invent text. Translation should use the OCR
HTML cell text, never the PDF text layer (which may be hidden or garbled):

1. For each accepted table, translate cell text with caption + header context.
   Skip numeric/unit/reference-only cells; protect LaTeX with existing math
   placeholders; preserve numbers, citations and symbols; normalize `zh` to
   Simplified Chinese.
2. Typeset each cell in its recovered rectangle using the original word height
   as the font-size hint, with wrap + shrink-to-fit; a cell that cannot fit
   keeps its source text instead of overflowing.
3. For in-place writeback, strip text operators only inside the table's cell
   boxes (or whole table region when all cells are redrawn), keeping vector
   rules, fills, images and backgrounds intact.
4. For rotated tables, draw the translated cell text at the same display
   rotation as the source table.
5. If the confidence gate rejects a table, leave the original table untouched.

## 3. Corpus benchmark

Script: `scripts/benchmark_tables.py`.

Corpus: default PaperForge vault
(`.paperforge/ocr/*/.pfocr-bundle`) with source PDFs resolved from
`meta.json` (including `[[...]]` vault links and `storage:` paths).

Final run:

- 949 OCR bundles processed
- 2,101 table assets discovered from resolved blocks
- 4 missing source PDFs (`no_pdf`)
- fit time: median 8.5 ms, p95 110.6 ms per table (PDF evidence extraction is
  cached per bundle/page)

| Status | Tables | Share of readable-PDF tables (2,097) |
|---|---:|---:|
| `ok` | 1,875 | 89.4% |
| `ok_geometry` | 3 | 0.1% |
| `weak` | 93 | 4.4% |
| `failed` | 33 | 1.6% |
| `no_text_layer` | 89 | 4.2% |
| `empty_grid` | 4 | 0.2% |
| `no_pdf` | 4 | excluded above |

Token agreement distribution (all fitted tables):

- median: **0.963**
- p25: **0.906**
- p10: **0.737**

Feature slices:

| Feature | `ok` | `weak` | `failed` | `no_text_layer` |
|---|---:|---:|---:|---:|
| merged cells (row/col span) | 838 | 48 | 16 | 64 |
| inline math / LaTeX | 1,282 | 59 | 19 | 32 |
| rotated table text | 82 | 13 | 4 | 0 |
| continuation tables | 239 | 20 | 4 | 1 |
| wide (>= 8 columns) | 299 | 27 | 9 | 36 |
| tall (>= 20 rows) | 213 | 15 | 4 | 7 |
| full-row (colspan) | 294 | 11 | 4 | 13 |

## 4. Regression cases found and fixed

| Case | Symptom | Fix / result |
|---|---|---|
| Hidden running text under table (`6BSIRCUB` p3) | body lines merged into table rows, ratio 0.22 | restrict by table-block evidence tokens; ratio 0.97 |
| Garbled embedded font (`64AWS4SU` p3/p4) | PDF words read `5HDFWLRQ`, token match ~0 | geometry-only fallback; rows/columns recovered |
| Rotated table content (`37LK5T97` p5–9, `5BDEC35B` p5) | char-split PDF words, 0.01 ratio | span-fragment merge + coordinate rotation; 0.94–1.0 |
| Page `/Rotate 90` (`4UZNVQSG` p9) | must not be confused with rotated content | word-shape check keeps page rotation untouched; ratio 1.0 |
| Multi-row header + rowspans (`24EZZ7CS` p22) | missing anchors, ratio 0.32 | high-confidence row anchors + duplicate headers; ratio 1.0 |
| Empty label header (`2332GHPT` p4) | first column collapsed | padding inference from anchored gutters; ratio 0.91 |
| Split decimals / arrows (`2332GHPT`, `4M3K4W7C`) | `1.6` vs `1 . 6`, `↑` dropped | decimal tokenization + math arrow mapping; 0.91–1.0 |
| Phantom trailing column (`7VYEGRG6`) | extra empty OCR column | trailing-empty column removal; 0.86 |
| Repeated merged header (`65L73ZEZ`) | duplicate header cells polluted columns | adjacent header merge; columns now correct; text agreement 0.52 -> gated |
| CJK source table (`2UIPV93M` p58) | CJK tokens ignored | CJK token regex; ratio 0.45 -> 0.68 (weak) |

## 5. Remaining limitations / failure classes

1. **Image-only tables** (`24YKLTHQ` p4, `28JLIHLS` p3, `4PFR9M5N` etc.):
   89 tables have no cell text layer. Geometry fallback cannot invent fonts from
   nothing; keep the original table, or build an HTML-render fallback in the
   product layer.
2. **OCR HTML structurally wrong** (`2HJSWV3V` p2, `65L73ZEZ` p4,
   `DIKN9ZW5` long review tables): duplicated/merged headers, shifted cells, or
   table halves merged by OCR. These remain `weak`/`failed` and must not be
   auto-overwritten.
3. **Dense wrapped row labels without horizontal rules** (`4CBS2KKE` 43 rows,
   `4IG7M4FI` merged row sections): row DP can under/over-group lines. They are
   in `weak`; per-cell rendering must keep source for low-confidence cells.
4. **Empty HTML tables** (4 tables) can be table captions falsely promoted by
   OCR; skip safely.
5. **Missing PDF files** (4 bundles) are environment issues, not geometry
   failures.
6. **No end-to-end translated-table visual benchmark yet**: this branch tests
   geometry/confidence; next step is the cell translation + in-place overlay
   proof on a stratified subset (rotated, merged, hidden layer, continuation).

## 6. Verification

- `python scripts/benchmark_tables.py --library D:/L/OB/Literature-hub --json ...`
  (report generated from the full 2,101-table corpus).
- `python -m pytest tests/test_tables.py -q`
- `ruff check src/paperforge_trans/tables.py src/paperforge_trans/mathrich.py tests/test_tables.py scripts/benchmark_tables.py`
