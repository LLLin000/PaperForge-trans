# PaperForge-trans GUI

Native eframe front end for the PaperForge-trans CLI. The engine remains a subprocess so the same JSONL interface can be used by PaperForge or a future Rune host.

## Build and run

```sh
cd gui
cargo run -- --pdf paper.pdf --bundle DocumentBundle --out translated
```

Without flags, enter the PDF, OCR bundle, and output paths in the UI (native file dialogs are intentionally not included; paths may be typed or files/directories dragged in). Supported startup flags are `--pdf`, `--bundle`, `--out`/`--output`, `--provider openai|ollama|mock`, `--from`, and `--to`.

Settings are stored in the user's config directory at `paperforge-trans/gui_settings.json`; the API key is session-only and never serialized. The engine executable can be selected with `PAPERFORGE_TRANS_PYTHON` (defaults to `python`). Provider configuration is passed through `PAPERFORGE_TRANS_API_KEY` / `OPENAI_API_KEY`, `PAPERFORGE_TRANS_BASE_URL`, `PAPERFORGE_TRANS_MODEL`, `PAPERFORGE_TRANS_OLLAMA_URL`, `PAPERFORGE_TRANS_OLLAMA_MODEL`, and `PAPERFORGE_TRANS_WORKERS`.

The GUI invokes `python -m paperforge_trans.cli translate … --events`. Stdout JSONL events update progress and stage performance; `translation.json` supplies final `performance`, and `previews/page_*.png` populate the gallery. Stderr and non-JSON stdout are shown as logs. Cancel terminates the child process.

If `--out` points at an existing output directory, its previews and performance metrics load at startup. Rune/egui/PaperForge frontend evaluation is in [`../docs/GUI_RUNE_EVAL.md`](../docs/GUI_RUNE_EVAL.md). A screenshot is at [`../docs/assets/gui.png`](../docs/assets/gui.png).
