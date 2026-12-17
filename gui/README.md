# PaperForge-trans GUI（实验性，不随 Release 发布）

> 当前发行版本为 CLI-only，本目录 GUI 保留作实验代码，不参与 Release 打包；后续接入 PaperForge 时重新设计界面。

Historical development notes below describe the experimental Rune front end. Release archives now contain only the standalone CLI and fonts.

## Download and run

Download the archive for your operating system and architecture from the project's Releases page:

- Windows/Linux: `PaperForge-trans-v<version>-<os>-<arch>.zip`; extract it and run `paperforge-trans(.exe)`.
- macOS: `PaperForge-trans-v<version>-macos-<arch>.zip`; extract it and open `PaperForge-trans.app` (right-click → Open on first launch; builds are ad-hoc signed, not notarized).

The bundled CLI and `fonts/` are resolved automatically. First-run defaults use PaddleOCR API for OCR and the OpenAI-compatible endpoint `http://127.0.0.1:11434/v1` with model `hy-mt2-translate:latest` for translation. Configure a cloud-compatible endpoint, model, and API key in settings when desired. OCR provider keys are supplied through settings for the session and are not saved.

## Build from source

The GUI requires Rust/Cargo and Rune's native build dependencies. The CLI requires Python 3.11+ and the PaperForge-trans Python package plus its dependencies.

```sh
cd gui
cargo run -- --pdf paper.pdf --out translated
```

Without flags, enter the PDF and output paths in the UI (paths may be typed or files/directories dragged in). Startup flags include `--pdf`, `--out`/`--output`, `--provider openai|ollama|mock`, `--from`, and `--to`.

When running from source, the GUI starts `python -m paperforge_trans.cli translate … --events`. Set `PAPERFORGE_TRANS_CLI` to use a specific CLI executable, or `PAPERFORGE_TRANS_PYTHON` to select Python. These overrides are for development; release bundles discover their adjacent CLI automatically (and set `PYTHONUTF8=1`; Windows console windows are hidden). The GUI also reads stdout JSONL events for progress, logs stderr, and loads previews/performance from output artifacts. Cancel requests graceful cancellation over stdin.

Settings are stored in the user's config directory at `paperforge-trans/gui_settings.json` (`%APPDATA%` on Windows, `~/.config` on Linux, `~/Library/Application Support` on macOS); the translation API key and OCR token are session-only. Provider settings are passed through `PAPERFORGE_TRANS_API_KEY`, `PAPERFORGE_TRANS_BASE_URL`, `PAPERFORGE_TRANS_MODEL`, `PAPERFORGE_TRANS_OLLAMA_URL`, `PAPERFORGE_TRANS_OLLAMA_MODEL`, and `PAPERFORGE_TRANS_WORKERS`.

If `--out` points at an existing output directory, previews and performance metrics load at startup. See [`../docs/GUI_RUNE_EVAL.md`](../docs/GUI_RUNE_EVAL.md) for the Rune evaluation and [`../docs/assets/gui.png`](../docs/assets/gui.png) for a screenshot.
