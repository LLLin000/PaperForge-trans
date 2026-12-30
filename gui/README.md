# PaperForge-trans GUI（实验性，不随 Release 发布）

> 当前发行版本为 Zero-Python CLI-only（`v0.4.4`），本目录 Rune GUI 保留作实验代码，不参与 4 平台 Release 打包；桌面端主界面由 `PaperForge` Obsidian 插件与 `PaperForge-Desktop` 承接。

This directory contains the experimental Rune desktop front end (`paperforge-trans-gui`, renamed to avoid colliding with the `paperforge-trans` Rust CLI binary). It delegates translation runs to the native Rust CLI via [`paperforge-sdk`](https://github.com/LLLin000/PaperForge-sdk) (`v0.3.1`, Protocol `0.1.0`, `trans.translate`). Release archives contain only the standalone CLI, Pdfium library, fonts, and notices (no `ocr/` PyInstaller directory).

## Architecture

- Binary name: `paperforge-trans-gui` (version `0.4.4`, `rust-version = "1.89"`).
- Execution layer: `paperforge-sdk` (`git = "https://github.com/LLLin000/PaperForge-sdk", tag = "v0.3.1"`, protocol `0.1.0`) calling `trans.translate` with JSONL event streaming and atomic cancellation.
- CLI auto-discovery order:
  1. `PAPERFORGE_TRANS_BIN`
  2. `PAPERFORGE_TRANS_CLI`
  3. Sibling `paperforge-trans(.exe)`
  4. `paperforge-trans` on `PATH`
- OCR discovery & credentials belong exclusively to native Rust `paperforge-ocr-rs` (`PADDLEOCR_ACCESS_TOKEN`, `PADDLEOCR_API_TOKEN`, or `MINERU_API_KEY` in the process environment). The GUI runner never injects OCR tokens; it only forwards `ocr_provider` when set.

## Build from Source

Requires Rust 1.89+ and Rune's native build dependencies:

```sh
cd gui
cargo run --bin paperforge-trans-gui -- --pdf paper.pdf --out translated
```

Without flags, enter the PDF and output paths in the UI (paths may be typed or files/directories dragged in). Startup flags include `--pdf`, `--out`/`--output`, `--provider openai|ollama|mock`, `--ocr-provider`, `--from`, and `--to`.

First-run defaults use `http://127.0.0.1:11434/v1` with model `hy-mt2-translate:latest` for translation. Settings are stored in the user's config directory at `paperforge-trans/gui_settings.json` (`%APPDATA%` on Windows, `~/.config` on Linux, `~/Library/Application Support` on macOS); the translation API key is session-only and passed via `ToolRequest.options` (`PAPERFORGE_TRANS_API_KEY` inside the SDK adapter).

See [`../docs/archive/GUI_RUNE_EVAL.md`](../docs/archive/GUI_RUNE_EVAL.md) for the historical Rune evaluation and [`../docs/assets/gui.png`](../docs/assets/gui.png) for a screenshot.
