# PaperForge Integration & User-Value Roadmap

Date: 2026-12-18. Scope: what to absorb from PDFMathTranslate / BabelDOC, what to develop from our own strengths, and how PaperForge-ocr/trans should plug into the host.

## Absorb from pdf2zh / BabelDOC (priority order)

| Priority | Capability | Why it matters for PaperForge users | Suggested scope |
|---|---|---|---|
| P0 | **Bilingual PDF** (alternating pages first, side-by-side later) | Compare original and translation while reading; citations and terminology checking | Reuse existing translation/typeset artifacts; add `--bilingual alternate` first |
| P0 | **Page range** (`--pages 1-5`) | Long papers, partial re-translation, OCR cost control | Propagate to OCR provider + bundle/cache keys; native path naturally per-page |
| P1 | **Glossary / terminology** | Domain accuracy (medical/CS terms), user control | Existing JSON glossary; add CSV/TSV, per-project glossary, explicit prompt override |
| P1 | **Provider adapter boundary** | Users behind proxies or non-OpenAI-compatible APIs | Keep OpenAI-compatible default; add pluggable adapter for Anthropic/Gemini/custom headers |
| P1 | **Preserve PDF interactions** | Links, bookmarks, annotations must survive translation | Audit overlay composition; add link/outline/annotation preservation tests |
| P2 | **Formula/table fidelity** | Complex formulas and table text are the main remaining visual gap | Keep original formula crops or render math; optional table-inner-text translation |
| P2 | **Batch/server packaging** | Team and PaperForge server use | Docker image or batch CLI; no WebUI/GUI commitment |
| P2 | **Accuracy benchmark** | Prove quality rather than sample anecdotes | Fixed corpus + role/layout/text metrics; compare against pdf2zh/BabelDOC |

## Develop our own advantages

| Advantage | Current state | Next development |
|---|---|---|
| Structured OCR → layout separation | PaperForge-ocr bundle (L1–L5), role/reading-order/owner ledger | Add native text-layer fast path + page router (`docs/NATIVE_LAYOUT_FEASIBILITY.md` in PaperForge-ocr) |
| Flow/anchor layout model | Body flows across columns/pages; captions/footnotes anchored | Extend to vector/composite figures and table inner regions; preserve links/outlines |
| Host-ready artifacts | `translation.json` with block IDs, source/target, line bboxes; `--events` JSONL; cache | Versioned JSON Schema + stable Python API contract for PaperForge; bilingual alignment in artifact |
| Reliability | Retry/backoff, output validation, prompt-leak guard, per-unit fallback, cancel, resume cache | Add page-level resume, structured warnings, deterministic run manifest |
| User/agent setup | `setup` TUI + `setup --non-interactive --json`, `doctor`, `INSTALLATION.md` | Keep CLI-first; add `--profile`, config validation, offline/local-OCR guidance |
| Typography | CJK fallback, justification, title centering, sup/sub, line-level mapping | Formula rendering, table text option, bilingual layout |

## PaperForge host contract (keep small)

- PaperForge calls `paperforge_ocr.parse_document` / `derive_document` or consumes a committed `DocumentBundle`; PaperForge-trans consumes the same bundle and emits `translated.pdf` + `translation.json` + previews.
- Keep `--events` JSONL and `translation.json` as the integration surface; version both.
- Host UI (reading pane, side-by-side original/translation, progress) should be designed in PaperForge, not in a separate desktop GUI; CLI-only release remains the distribution target.
- For digital PDFs, route OCR per page: native text layer + lightweight layout classifier, OCR only scanned/garbled pages.
