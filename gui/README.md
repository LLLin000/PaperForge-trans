# PaperForge-trans GUI（实验性，不随 Release 发布）

> 当前发行版本为 CLI-only，本目录 GUI 保留作实验代码，不参与 Release 打包；后续接入 PaperForge 时重新设计界面。

This directory contains the experimental Rune desktop front end (`paperforge-trans-gui`, renamed to avoid colliding with the `paperforge-trans` Rust CLI binary). It delegates translation runs to the Rust CLI via [`paperforge-sdk`](https://github.com/LLLin000/PaperForge-sdk) (`trans.translate`). Release archives contain only the standalone CLI, `ocr/` sidecar, Pdfium library, fonts, and notices.

## Architecture

- Binary name: `paperforge-trans-gui` (version `0.1.4`, `rust-version = "1.89"`).
- Execution layer: `paperforge-sdk` (`path = "../../PaperForge-sdk"`, protocol `0.1.0`) calling `trans.translate` with JSONL event streaming and atomic cancellation.
- CLI auto-discovery order:
  1. `PAPERFORGE_TRANS_BIN`
  2. `PAPERFORGE_TRANS_CLI`
  3. Sibling `paperforge-trans(.exe)`
  4. Sibling `paperforge-trans-cli(.exe)`
  5. `paperforge-trans-cli/paperforge-trans-cli(.exe)`
  6. Fallback: `python -m paperforge_trans.cli` (`PAPERFORGE_TRANS_PYTHON` overrides `python`)
- OCR credentials and readiness are managed exclusively by `PaperForge-ocr` (for example `PADDLEOCR_ACCESS_TOKEN`, `PADDLEOCR_API_TOKEN`, or `MINERU_API_KEY` in the process environment). The GUI runner does **not** inject OCR tokens; it only passes `ocr_provider` when set.

## Build from source

Requires Rust 1.89+, a sibling checkout of `PaperForge-sdk` at `../../PaperForge-sdk`, and Rune's native build dependencies.

```sh
cd gui
cargo run --bin paperforge-trans-gui -- --pdf paper.pdf --out translated
```

Without flags, enter the PDF and output paths in the UI (paths may be typed or files/directories dragged in). Startup flags include `--pdf`, `--out`/`--output`, `--provider openai|ollama|mock`, `--ocr-provider`, `--from`, and `--to`.

First-run defaults use `http://127.0.0.1:11434/v1` with model `hy-mt2-translate:latest` for translation. Settings are stored in the user's config directory at `paperforge-trans/gui_settings.json` (`%APPDATA%` on Windows, `~/.config` on Linux, `~/Library/Application Support` on macOS); the translation API key is session-only and passed via `ToolRequest.options` (`PAPERFORGE_TRANS_API_KEY` inside the SDK adapter).

If `--out` points at an existing output directory, previews and performance metrics load at startup. See [`../docs/GUI_RUNE_EVAL.md`](../docs/GUI_RUNE_EVAL.md) for the Rune evaluation and [`../docs/assets/gui.png`](../docs/assets/gui.png) for a screenshot.
