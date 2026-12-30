# Installation and Headless Use (`v0.4.4`)

## Install the CLI (4-Target Release Matrix)

Download the matching `PaperForge-trans-v<version>-<platform>-<arch>.zip` archive from [GitHub Releases](https://github.com/LLLin000/PaperForge-trans/releases) and verify `SHA256SUMS.txt`:

- `windows-x86_64`
- `linux-x86_64`
- `macos-aarch64` (Apple Silicon)
- `macos-x86_64` (Intel)

Extract the archive and run `paperforge-trans.exe` (Windows) or `paperforge-trans` (macOS/Linux), or add the extracted directory to `PATH`. **Zero Python runtime is required.**

Release archives contain:
- `paperforge-trans(.exe)` — standalone Rust CLI binary
- Platform Pdfium shared library (`pdfium.dll`, `libpdfium.so`, or `libpdfium.dylib`) for PNG preview rendering
- `fonts/` — bundled CJK/Latin typography assets
- `README.md`, `INSTALLATION.md`, `THIRD_PARTY_NOTICES.md`, and `LICENSE`

> **No `ocr/` PyInstaller directory**: As of `v0.4.4`, `PaperForge-trans` is 100% Zero-Python and no longer bundles a frozen Python `ocr/` directory. For automatic PDF OCR, place the standalone native Rust `paperforge-ocr-rs(.exe)` binary (from [PaperForge-ocr Releases](https://github.com/LLLin000/PaperForge-ocr/releases)) alongside `paperforge-trans(.exe)`, on `PATH`, or point `PAPERFORGE_OCR_BIN` to it.

```sh
paperforge-trans --version
```

### Build from Source

Requires Rust **1.89+**. `Cargo.toml` pins `paperforge-sdk` directly via Git tag (`v0.3.1`), so standalone checkouts build without requiring a sibling `PaperForge-sdk` directory:

```sh
python scripts/fetch_fonts.py --outdir build/fonts
cargo build --release --locked
cargo test --locked
./target/release/paperforge-trans --version
```

OCR executable discovery order in `paperforge-trans`:
1. `PAPERFORGE_OCR_BIN` (if set, fails fast if invalid)
2. Sibling `paperforge-ocr-rs(.exe)` beside `paperforge-trans(.exe)`
3. `paperforge-ocr-rs` on `PATH`
4. Legacy fallback: sibling `paperforge-ocr(.exe)` → `paperforge-ocr` on `PATH`

PNG previews dynamically load Pdfium (`PAPERFORGE_TRANS_PDFIUM` / `PAPERFORGE_PDFIUM_PATH` / sibling library). Pass `--no-preview` if PNG previews are not needed.

The separate Rune GUI (`gui/`) is experimental and is not included in releases.

## Configure Without Prompts

`setup --non-interactive` never prompts and configures **translation only**. Precedence: CLI flag > environment variable > saved config file > default (local Ollama at `http://127.0.0.1:11434/v1`, model `hy-mt2-translate:latest`).

OCR provider selection, credentials, readiness, and status belong to `PaperForge-ocr`. `paperforge-trans` only forwards `--ocr-provider` / `--ocr-config` / `--ocr-config-file` (or reuses `--bundle`); OCR credentials are never stored in trans config.

Local Ollama:

```sh
paperforge-trans setup --non-interactive --skip-test --json
```

Cloud OpenAI-compatible translation:

```sh
export PAPERFORGE_TRANS_BASE_URL="https://api.example.com/v1"
export PAPERFORGE_TRANS_MODEL="your-model"
export PAPERFORGE_TRANS_API_KEY="your-translation-key"
paperforge-trans setup --non-interactive --json
```

Inspect OCR readiness separately using `paperforge-ocr-rs`:

```sh
paperforge-ocr-rs providers --json   # capabilities, state, ready, credential_env, help_url
paperforge-ocr-rs doctor --json      # runtime, embedded arbiter models, provider_status
```

Typical OCR environment variables: PaddleOCR `PADDLEOCR_ACCESS_TOKEN` / `PADDLEOCR_API_TOKEN`; MinerU cloud `MINERU_API_KEY`.

Translation configuration is stored at `%APPDATA%\paperforge-trans\config.toml` (Windows), `~/Library/Application Support/paperforge-trans/config.toml` (macOS), or `$XDG_CONFIG_HOME/paperforge-trans/config.toml` / `~/.config/paperforge-trans/config.toml` (Linux) with `0600` permissions on Unix (override with `--config` or `PAPERFORGE_TRANS_CONFIG`).

Check readiness:

```sh
paperforge-trans doctor --json
```

## Run and Automate Translation

```sh
# Full translate with streaming JSONL events & graceful stdin cancellation
paperforge-trans translate paper.pdf --output out --cache-out out/cache.json --events --cancel-stdin

# Zero-network, cache-backed PDF re-render (Scheme A)
paperforge-trans render paper.pdf -b out/ocr_bundle --cache out/cache.json -o out/rendered.pdf --font-preset medium_serif --json
```

Exit codes: `0` success; `1` runtime/test failure; `2` invalid CLI invocation; `130` cancelled via `--cancel-stdin` or interactive abort.

## Release Packaging (Zero-Python Rust Packager)

```sh
cargo build --release --locked
cargo run --manifest-path packager/Cargo.toml --release --locked -- \
  --fonts-dir build/fonts --pdfium build/pdfium --outdir dist-desktop
```

The packager stages `paperforge-trans(.exe)`, platform `libpdfium`, `fonts/`, and notices, verifies that no legacy `ocr/` directory exists, and smoke-tests `--version` and `doctor --json` before zipping.

## Troubleshooting

- `Connection refused` at local Ollama: start Ollama and verify the model is pulled (loopback requests bypass system HTTP proxies automatically).
- Missing OCR credentials or binary: ensure `paperforge-ocr-rs` is co-located or on `PATH` (or set `PAPERFORGE_OCR_BIN`), then run `paperforge-ocr-rs providers --json` and `paperforge-ocr-rs doctor --json`.
- Missing Pdfium or CJK font: use a complete release archive, set `PAPERFORGE_TRANS_PDFIUM` / `PAPERFORGE_FONTS_DIR` / `PAPERFORGE_TRANS_FONT`, or pass `--no-preview`.
