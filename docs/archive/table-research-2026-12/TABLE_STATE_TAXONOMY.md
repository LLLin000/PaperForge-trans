# Table Translation: State Taxonomy and Solution Contract

Status: research branch (`research/robust-table-translation`), **pre-implementation review**.
Date: 2026-12-19.

This document records every table state that can occur in real journal PDFs /
PaperForge-ocr bundles, the intended handling, and the cases that still need a
product decision before renderer work starts. It intentionally does not add
production code.

Legend:

| Code | Meaning |
|---|---|
| `OK` | deterministic handling exists in the table research module, or is covered by a clear low-risk rule |
| `PLAN` | handling is specified and implementable, but not yet wired into translation/render |
| `DECIDE` | a product policy choice is required; current safe fallback is documented |
| `GAP` | no reliable solution yet; must keep the original table or fail safely |

## 1. Two layers of “table state”

Do not conflate these two objects:

1. **Logical table inventory** (`table_inventory.json`): one table number,
   caption, notes, continuation/segments, and one or more `segments`.
2. **Table asset** (`resolved_document.json` / inventory fallback): one block
   with `bbox` + OCR table HTML (`table_asset` or `table_html`).

Current corpus profile (`<private-literature-corpus>`, 949 bundles):

- 1,514 logical tables in `table_inventory`.
- 13 tables have 2 `segments`; 55 tables carry `note_texts`; 52 have
  `is_continuation=true`; 194 captions contain a continuation marker.
- 32 inventory entries have empty `html_content` and empty `assistive_text`.
- 206 pages contain more than one table.
- Table-asset benchmark: 2,101 assets, 2,097 with readable PDF:
  `ok=1875`, `ok_geometry=3`, `weak=93`, `failed=33`,
  `no_text_layer=89`, `empty_grid=4`; `no_pdf=4`.

The current research module (`src/paperforge_trans/tables.py`) only recovers
geometry and confidence for individual table assets. It does **not** yet use
inventory-level `table_id`, `segments`, `note_texts`, or translation/render
state.

## 2. State taxonomy and solutions

### A. Discovery, ownership, and table grouping

| ID | State | Detection / signal | Solution | Status / fallback |
|---|---|---|---|---|
| A1 | Standard table: caption + one asset, resolved table block, valid HTML | `table_inventory` match + resolved `table_asset`/`table_html` | Load resolved HTML and bbox; fit grid to PDF words/rules; translate cells | `OK` geometry; `PLAN` translate/render |
| A2 | Table exists only in inventory fallback; resolved block missing | inventory entry has HTML + bbox, no resolved asset | Fallback to inventory; deduplicate by page/rounded bbox | `OK` |
| A3 | Same-page continuation merged into one logical table (`segments` > 1) | inventory `segments` length > 1; segment bboxes | Treat all segments as one logical table; fit each segment separately; translate with one table/caption context; never duplicate caption | `PLAN` |
| A4 | Cross-page continuation (`Table 1 (continued)`, `_p2`, repeated header) | `table_number` / `is_continuation` / caption marker / `_pN` suffix | Group by formal table number; per-page geometry and fixed page layout; repeat header translation consistently; do not invent cross-page rowspans | `PLAN` |
| A5 | Multiple tables on one page | >1 inventory table or asset on a page; separate bboxes | Fit each asset independently; do not collapse by rounded bbox; keep per-table confidence | `OK` / needs dedup regression |
| A6 | Caption without asset / image-only table not represented by a table asset | `has_asset=false`, no HTML/bbox | Keep source; do not promote caption as a table; optionally report internal diagnostic | `PLAN` safe fallback |
| A7 | Table-like object is misclassified by POCR as body/figure, or a genuine figure/body block is promoted to table | no inventory asset, role conflict, low arbiter confidence | Do not re-infer roles in trans; consume POCR roles/ownership; fix upstream in PaperForge-ocr if systematic | `GAP` coordination with POCR |
| A8 | One table split into two OCR HTML tables, or two side-by-side tables merged into one OCR HTML | multiple captions/bboxes; table grid vs vector rules mismatch; low fit ratio | Detect via vector rules/caption/geometry; keep original if ambiguous. Optional later: split by rule geometry only when unambiguous | `DECIDE` |
| A9 | Nested HTML table inside a cell | parser depth > 1; warning `nested table flattened` | Current parser flattens; treat as low confidence/fallback unless a flattening contract is proven | `DECIDE` / safe fallback |

### B. OCR/HTML content and text quality

| ID | State | Detection / signal | Solution | Status / fallback |
|---|---|---|---|---|
| B1 | Clean cell text + standard HTML (`td`/`th`, `rowspan`/`colspan`) | parsed grid | Parse logical grid; align tokens to PDF words | `OK` |
| B2 | Inline math/LaTeX, Greek, arrows, sup/sub, citations, percent/range symbols | `$`, `\`, `<sup>/<sub>`, rich text | Preserve in cell model; protect math placeholders; do not translate symbol-only cells | `PLAN` |
| B3 | OCR repeats a merged header label into adjacent cells; phantom trailing empty column | duplicated adjacent header text; trailing empty column | Collapse first two header rows only when adjacent identical; drop fully empty trailing column. Risk: legitimate repeated headers must stay separate | `OK` with conservative regression |
| B4 | Multi-row headers, rowspans/colspans, full-row section headers | HTML spans + grid | Span-aware cell rectangles; header context across rows; column anchors from high-confidence cells, not repeated numbers | `OK` geometry; `PLAN` header translation |
| B5 | Multi-line cells, `<br>`, multiple paragraphs, bullets, abbreviations | HTML line breaks/paragraphs; wrapped PDF lines | Reconstruct words across PDF lines; preserve paragraph breaks; wrap translated text inside cell | `PLAN` |
| B6 | Table notes (`note_texts`) attached outside the asset; caption separate; notes inside HTML | inventory `note_texts` / `note_block_ids` / caption | Treat caption/notes as table-owned metadata; translate notes with table context; preserve footnote markers; avoid translating notes twice as body | `PLAN`; current `TableAsset` only stores caption |
| B7 | OCR text differs from PDF text (correction, hyphenation, line-break split) | token ratio < 1; word fragments | Use OCR HTML as authoritative text; use PDF only for geometry. Do not substitute hidden/garbled PDF text | `OK` design; needs cell-level fallback tests |
| B8 | Empty HTML table, HTML only in `assistive_text` or absent | `empty_grid`, no `<table` | Empty grid → skip; `assistive_text`/inventory fallback → load if it is a real table; 32 inventory entries need explicit skip/fallback audit | `OK` fallback; 32 audit |
| B9 | Hidden running text underneath a table overlay | table block evidence spans; token mismatch | Restrict PDF evidence tokens to table block spans. Risk: numbers/punctuation and very short words are retained by heuristic; add a stricter ownership signal for ambiguous overlaps | `OK` tested; `PLAN` harden |
| B10 | OCR provider variation: PaddleOCR vs MinerU table HTML/bbox granularity | provider name / raw schema | Normalize into one `TableGrid` + `TableAsset` contract; add provider fixtures. No provider-specific branches downstream | `PLAN` |
| B11 | Embedded icons/images, checkmarks, chemical structures, mini-plots inside cells | cell HTML non-text/image or cell contains picture; PDF image/vector overlap | Preserve cell visuals; translate text only; skip icon-only/checkmark cells. Text painted inside an image is out of scope | `OK` preserve / `DECIDE` image-text |
| B12 | Garbled PDF font encoding; control characters; no text layer | token ratio ~0, control glyphs, no PDF words | Garbled layer → geometry-only if enough rules/headers; no words → image-only fallback. Never invent text from garbled layer | `OK` geometry-only partial; `GAP` full recovery |
| B13 | CJK/Latin mixed content; CJK source; RTL/Arabic/Hebrew; vertical CJK | Unicode scripts + cell directions | CJK token regex + CJK line breaking; RTL/vertical shaping requires dedicated renderer and fallback until verified | `PLAN` CJK; `GAP` RTL/vertical |
| B14 | Locale numbers/units: `1,234`, `12,3`, ranges, `±`, `%`, `µ` | numeric/unit regex | Tokenize numbers/units robustly; protect numeric/unit cells; normalize only display-safe punctuation | `PLAN` |

### C. PDF geometry, page layout, and visual preservation

| ID | State | Detection / signal | Solution | Status / fallback |
|---|---|---|---|---|
| C1 | Ordinary axis-aligned table with vector rules (three-line or full grid) | vectors + bbox | Use rules for exact row/column bounds; fit cell rectangles | `OK` |
| C2 | Borderless table / whitespace-aligned / no internal rules | no matching rules; word clusters | DP row partitioning + header/alpha anchors + gap boundaries; confidence gate | `OK` partial; `weak` fallback |
| C3 | Partial, irregular, or broken rules; merged cells | rule count mismatch; sparse vectors | Use rules only when complete; otherwise line/token anchors + padding; geometry score gate | `OK` tested |
| C4 | Table inside a two-column page, full-width float, sidebar, or next to body text | POCR block role/owner/reading order; bbox | Table is a fixed POCR slot; translate inside its bbox; never steal body flow; keep surrounding layout | `PLAN`; fixed geometry must be explicit |
| C5 | Table text rotated 90/180/270 inside an upright page; only header rotated | span directions/word shapes; per-cell directions | Whole-table rotation transform is implemented; mixed per-cell rotation is not. Mixed orientation requires per-cell direction model or fallback | `OK` whole table 90; `GAP` mixed orientation |
| C6 | PDF page `/Rotate 90/180/270`; landscape page; mixed page sizes | PDF backend page rotation/page size | Normalize to canonical display coordinates; transform cell rects and writeback consistently | `OK` tested for page + content rotation; needs 180/270 fixtures |
| C7 | Non-zero MediaBox/CropBox origin; provider-normalized vs PDF coords; clipping | backend page boxes; coordinate space tag | One canonical `PageGeometry`; all table bbox/cell/rule transforms through it | `PLAN`; current code has coordinate conversion but not full page-box tests |
| C8 | Wide table (≥8 cols), tall table (≥20 rows), table taller than page / spanning page height | grid dimensions / bbox | Shrink-to-fit + bounded font; if impossible, keep original table; optional continuation-page policy must not silently overflow | `DECIDE` |
| C9 | Colored/banded/highlighted/dark/gradient/pattern background; text over image | vector fills/images/background sampling | Remove only source text operators in cell boxes; never paint white masks; sample background for text contrast | `PLAN`; text-strip mechanics research only |
| C10 | Table artifacts (rules, fills, images, figure, chemical structure) | vectors/images overlapping cell/table | Preserve all non-text content; do not redraw rules unless fallback re-render is chosen | `PLAN` |
| C11 | Source text in Form XObject, annotation, clipped/cropped region, or non-page content stream | content-stream inspection; text may not be in page stream | Detect before stripping; if text cannot be removed safely, fallback original table | `GAP` / safe fallback |
| C12 | Scanned / skewed / low-DPI table; table text is only in image | no PDF words; OCR only | Image-only fallback; no invented geometry; optional future HTML re-render is a separate product mode | `DECIDE` |
| C13 | Hidden/overlapping body text behind table, duplicate text layers | evidence spans; overlapping text operators | Strip text only inside accepted cell/table boxes; preserve body outside; use table ownership evidence to avoid deleting unrelated text | `PLAN`; needs content-stream proof |
| C14 | Table extends beyond crop/visible page or crosses page boundary | bbox vs canonical page rect | Clip-aware fit; reject/fallback if cells outside visible region; no off-page text | `PLAN` |

### D. Translation output and table re-layout

| ID | State | Detection / signal | Solution | Status / fallback |
|---|---|---|---|---|
| D1 | Translated cell fits original cell on one line | font measurement | Write translated line with source style baseline/alignment | `PLAN` |
| D2 | Translation wraps to 2+ lines in original width | metrics vs cell width | Wrap CJK/Latin; maintain cell padding and line height; vertical align | `PLAN` |
| D3 | Translation exceeds cell even at minimum font; long URL/DOI/unbreakable token | metrics/min-font check | Per-cell fallback (keep source cell) or whole-table fallback; never clip silently | `DECIDE` policy |
| D4 | Table height would grow and collide with following text/caption/notes/page bottom | row height delta / obstacle check | Option 1 fixed geometry shrink-to-fit only; Option 2 expand rows and reflow following page content using unified layout engine. Choose one product contract | `DECIDE` |
| D5 | Column width / numeric alignment / centered header changes | cell type + style | Keep original column bounds; right-align numeric, left/center prose; do not auto-rebalance columns unless dynamic table layout is explicitly selected | `PLAN` / `DECIDE` |
| D6 | Header bold/size, body font, sup/sub, line spacing, cell padding | OCR/PDF style hints + source metrics | Map style hierarchy globally (header > body > note), preserve sup/sub, use one font fallback chain | `PLAN` |
| D7 | Caption/notes of a translated table | inventory caption/notes | Translate table-owned caption/notes separately from body; preserve table number and footnote symbols; place in their existing owner slots | `PLAN` |
| D8 | Mixed target/source language or already translated table | language detection / cell text | Skip cells already in target language; preserve mixed-language tokens; no forced re-translation | `PLAN` |
| D9 | Table is full-width in a two-column article; translation changes height/line count | page/column geometry | Fixed table bbox + shrink; if dynamic growth, reflow only using POCR-owned flow slots, never overlap columns | `DECIDE` |
| D10 | Output page count/size changes because table grows | layout pass | Keep original page count by default; continuation pages only with explicit table continuation contract | `DECIDE` |

### E. Translation semantics and protected content

| ID | State | Detection / signal | Solution | Status / fallback |
|---|---|---|---|---|
| E1 | Prose/header cells vs numeric/unit/symbol-only cells | token type + language detection | Translate prose/header; skip/preserve numbers, units, symbols, reference-only cells; allow mixed cells with protected tokens | `PLAN` |
| E2 | Citations, URLs, DOIs, abbreviations, gene names, proper nouns | regex/protected token patterns | Protect placeholders; validate restoration; do not translate identifiers | `PLAN` |
| E3 | LaTeX/rich math in cells | `$...$`, inline tags | Use existing math protection; keep source cell if math renderer cannot guarantee result | `PLAN` / existing global limitation |
| E4 | Same term/header repeated across cells, rows, continuation pages | repeated text / table context | Context-aware batch translation for table/caption; cache keyed by table context; preserve consistent translated header | `PLAN` |
| E5 | Table caption/notes provide disambiguation or abbreviation legend | inventory caption/notes | Include caption/header/notes in translation context; still translate notes separately for layout | `PLAN` |
| E6 | Table is a TOC, index, glossary, questionnaire, symbol legend, code block, or non-data table | semantic classification / caption + content | Treat as translatable text table only if cell grid is stable; otherwise preserve source. Add classification policy later | `DECIDE` |
| E7 | OCR text truncation/corruption, empty translation, length error | output validation | Retry within bounded budget; preserve source cell on persistent failure; record internal diagnostic | `PLAN` |
| E8 | EN→ZH vs ZH→EN expansion, RTL direction changes | source/target language + metrics | EN→ZH usually shrinks; ZH→EN requires stronger fit/reflow; RTL requires renderer support | `PLAN` / `GAP` RTL |

### F. Operations, gates, and product behavior

| ID | State | Detection / signal | Solution | Status / fallback |
|---|---|---|---|---|
| F1 | Document has no tables | no table assets | No-op; no empty table UI/diagnostic | `OK` |
| F2 | Confidence: `ok`, `ok_geometry`, `weak`, `failed`, `no_text_layer`, `empty_grid` | TableFit ratio/warnings | Translate only `ok` (and `ok_geometry` only with strict cell-by-cell gate); otherwise keep original. Do not show raw OCR-quality warnings to end users | `OK` contract; policy detail |
| F3 | Partial failure inside a table (one bad cell) | cell translation/geometry failure | Default whole-table fallback for visual consistency, or per-cell fallback if technically safe; decide before implementation | `DECIDE` |
| F4 | Cache/re-run/idempotency | cache key by provider + table content + settings | Cache accepted table result; never cache fallback as translated success; version bump invalidates old style output | `PLAN` |
| F5 | Huge table / many cells / cancellation / timeout | cell count, deadline, cancellation token | Bound concurrency; checkpoint per table; cancellation leaves last complete PDF untouched | `PLAN` |
| F6 | OCR bundle missing, provider auth/nice failure, encrypted/corrupt/missing PDF | existing pipeline errors | Fail early with actionable non-OCR-quality messages; never produce partial PDF pretending success | existing/`PLAN` |
| F7 | Missing fonts/glyphs for CJK/math/symbols | font fallback check | Per-glyph fallback; if unsupported glyph, keep source cell/table. Never render tofu | `PLAN` |
| F8 | Regression verification | visual + geometric gates | No overlaps, no blank masks, page count unchanged by default, text extraction check, per-table status report internal-only | `PLAN` |

## 3. What is already proven versus planned

Proven in the research branch (geometry/confidence only):

- Standard grid fitting, hidden-text token filtering, rotated whole-table text,
  garbled-layer geometry-only fallback, merged headers, duplicate header
  collapsing, phantom trailing column removal, no-text/empty-grid fallback.
- Corpus benchmark: 89.4% `ok` + 0.1% `ok_geometry`; 4.4% `weak`, 1.6%
  `failed`, 4.2% `no_text_layer`, 0.2% `empty_grid` among readable-PDF tables.
- Regression fixtures for hidden text, rotation, geometry-only, empty table,
  HTML asset loading, math helpers.

Still unproven or unimplemented:

- Cell translation + in-place writeback, text-only content-stream stripping,
  style/font mapping, table overflow policy, caption/notes rendering.
- Inventory segment/note/table-id grouping in the trans table adapter.
- Mixed-orientation cells, RTL/vertical text, image-only tables, XObject text,
  OCR split/merged tables, nested tables, per-cell fallback, dynamic reflow.

## 4. Holes that need a decision before coding

These are the places where a safe fallback exists, but no “good translation”
contract has been chosen yet.

### Hole 1 — Image-only / no-text-layer tables (89 / 2097 ≈ 4.2%)

There is no PDF text layer to remove. Options:

- **Safe default:** leave original table untouched; never claim full table
  translation coverage.
- **Aggressive option:** reconstruct the whole table from OCR HTML, cover the
  source image/table area, redraw rules/backgrounds/cells. This loses exact
  rule thickness, cell backgrounds, icons, chemical structures, and any
  embedded graphics; unless the table is text-only and visually simple, it is
  not “layout-preserving”.
- **Hybrid:** support HTML re-render only when the table has no images/fills and
  the user opts in; otherwise fallback.

Recommendation: safe default fallback first; add opt-in re-render later only
for simple image tables after visual proof.

### Hole 2 — Translation overflow and table growth

A translated cell can require more lines/height. Options:

- **Fixed-geometry contract:** keep original cell/table rectangles; shrink
  within a minimum font; if any cell still cannot fit, keep the original table
  (or source cell). No reflow of surrounding article.
- **Dynamic table layout:** allow row heights to grow, reflow following text
  and captions, possibly add continuation pages. This is a larger layout-engine
  change and can change page count.
- **Hybrid:** fixed geometry by default; explicit “allow table reflow” mode
  later.

Recommendation: fixed geometry + whole-table fallback for the first version;
do not silently clip or overlap. Need your call on whether “same page count”
is a hard promise.

### Hole 3 — OCR HTML structurally wrong / split-merged tables

Examples observed: `2HJSWV3V` p2 (two sides/columns merged), `65L73ZEZ` p4
(duplicated header/shifted cells), `DIKN9ZW5` long review tables, and
continuation/nested HTML edge cases.

- Safe path: low-confidence gate → keep original table.
- Repair path: ignore OCR HTML structure and reconstruct grid from PDF vector
  rules/word geometry; this can help tables with a correct PDF text layer but
  adds a second structure-recovery engine and its own failure modes.
- Partial path: translate only cells matched with high confidence; visually
  mixed English/Chinese table.

Recommendation: safe whole-table fallback first; only add PDF-grid repair as
a separate researched path if benchmark proves it on these exact cases. Need
your call whether partial mixed-language tables are acceptable.

### Hole 4 — Mixed orientation / vertical / RTL tables

Whole-table rotation is covered; mixed per-cell rotation, vertical CJK
headings, Arabic/Hebrew RTL shaping are not. There is no honest “good
solution” yet without a direction-aware cell layout/font shaper. Recommendation:
scope first version to axis-aligned Latin/CJK tables (including whole-table
rotation and page rotation); keep other cases original; revisit only if target
languages require them.

### Hole 5 — Non-page text content / XObject / annotations

If source table text is inside a Form XObject or cannot be removed by the
page content-stream filter, stripping only page operators leaves the English
text visible under the translation. Detection and safe fallback are required;
full XObject text editing is much more complex. Recommendation: detect and
fallback original; do not attempt a blind strip.

### Hole 6 — Unsupported semantic table types

TOC/index/glossary/questionnaire/symbol legends are not ordinary data tables.
They may translate correctly with the same grid contract, but should not be
assumed. Recommendation: translate only when grid confidence is high; otherwise
preserve; classify later.

### Hole 7 — Multi-segment / continuation / notes

Not a fundamental blocker, but current adapter ignores inventory metadata:
13 multi-segment tables, 55 tables with notes, 52 continuation flags, 194
continuation-like captions. This needs one explicit grouping contract before
implementation to avoid double-translating or losing context. This is a design
task, not a product-policy blocker.

## 5. Suggested decision summary

| Question | Recommendation |
|---|---|
| Image-only tables | Keep original; no visual-loss re-render in first version |
| Overflow | Fixed geometry + minimum font + safe fallback; same page count |
| OCR-structure failure | Whole-table fallback; no partial mixed-language table by default |
| Mixed orientation/RTL/vertical | Out of scope for first version; preserve original |
| XObject/unsafe text removal | Detect and preserve original |
| Captions/notes/continuations | Implement unified table metadata grouping |

Once these choices are confirmed, the next implementation slice should be:
1. table metadata adapter (inventory `table_id`, `segments`, `notes`, continuation
   grouping) + fit gate; 2. cell translation with protected tokens and bounded
   validation; 3. text-only content-stream strip + transparent cell overlay;
4. stratified real-corpus visual benchmark; 5. only then consider image-table
re-render or dynamic reflow.

## 6. Confirmed decisions (conservative v1)

The product decision is to ship the conservative contract first:

- Image-only / no-text-layer table: preserve the source table; do not rebuild it
  from HTML in v1.
- Overflow: preserve the table geometry, shrink text to a bounded minimum font,
  and if any cell still cannot fit, fall back to the source table. Do not change
  page count or reflow surrounding body text.
- OCR structure failure, mixed orientation, RTL/vertical text, XObject text, and
  unsafe content-stream removal: preserve the source table.
- Caption/notes: translate as table-owned metadata only when they have an
  explicit owner slot; never create a second copy in the body flow.
- No user-visible OCR-quality diagnostics; keep table status in internal
  artifacts.

### 6.1 Multi-segment tables (`segments` > 1)

Multi-segment tables are one logical unit, not independent tables:

1. Group by inventory `table_id` (fallback: formal table number + caption), and
   keep `caption`, `note_texts`, `is_continuation`, and ordered `segments`.
2. Each segment keeps its own page/bbox/block ownership and PDF geometry. Never
   merge row/col grids across a page break and never move a segment to another
   page.
3. Build one canonical column schema from the first complete segment. A
   continuation segment without a repeated header uses that schema; a repeated
   header is matched by normalized label and reuses the same translated labels.
4. Translate cells with one table/caption/notes context so terminology is
   consistent across segments; cache repeated header/cell translations.
5. If any segment fails structure confidence, text fitting, or writeback, fall
   back the whole logical table (all segments) to source; never leave a
   mixed-language continuation.
6. Notes belong to the logical table; map each note to its original block/slot
   and translate it once. Caption is translated once at its original slot.

### 6.2 Adaptive cell width/height (deferred mode)

Changing cell/column/row geometry is allowed only as a separate, explicit table
layout mode after the conservative baseline is proven. The rule is:

- v1: fixed table bbox and cell rects; wrap and shrink text inside them.
- v2 `adaptive` eligibility: high-confidence grid, text-only table, no embedded
  images/chemical structures, no complex fills/backgrounds, and simple
  axis-aligned rules that can be reconstructed safely. The table outer bbox
  remains fixed; measured text redistributes column widths and row heights
  inside that bbox, then rules/text are redrawn. If eligibility fails, use the
  conservative fallback.
- Changing table height beyond its bbox, pushing caption/body text, or adding
  continuation pages requires the unified page reflow engine and is not part of
  this work.

### 6.3 Bilingual lookup

Do not embed a hidden English layer in the translated PDF in this version:
duplicate text would pollute search/copy/accessibility and add PDF complexity.
Persist a sidecar mapping per translated cell (`table_id`, segment/block id,
cell row/col, source bbox, source text, translated text, source spans/hash) so
PaperForge can later provide a bilingual overlay/hover layer against the
original PDF.

