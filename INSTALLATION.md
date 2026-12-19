# Installation and headless use

## Install the CLI

Download the `PaperForge-trans-v<version>-<os>-<arch>.zip` asset from [GitHub Releases](https://github.com/LLLin000/PaperForge-trans/releases), choosing Windows, macOS, or Linux and the matching CPU architecture. Extract the complete archive and run `paperforge-trans.exe` on Windows or `paperforge-trans` on macOS/Linux from the extracted directory (or add that directory to `PATH`). No Python installation is needed for release archives.

Release archives contain the Rust CLI (`paperforge-trans(.exe)`), the Pdfium library used for PNG previews (`pdfium.dll`, `libpdfium.so`, or `libpdfium.dylib`), the frozen PaperForge-ocr runtime under `ocr/` (`ocr/paperforge-ocr(.exe)` plus its `_internal/` files), `fonts/`, README/INSTALLATION, and the OCR/trans licenses. The CLI discovers `ocr/` and the Pdfium library automatically; keep the extracted directory structure intact.

```sh
paperforge-trans --version
```

There is no PyPI package. The current engine and CLI are Rust (`rust/`, root `Cargo.toml`); `src/paperforge_trans/` remains the Python reference implementation for baselines.

For source development:

```sh
cargo build --release
cargo test
./target/release/paperforge-trans --version
```

OCR remains Python via PaperForge-ocr: the Rust CLI searches `PAPERFORGE_OCR_BIN`, `paperforge-ocr(.exe)` beside the binary, `ocr/paperforge-ocr(.exe)` beside the binary, `paperforge-ocr` on `PATH`, or falls back to `python -m paperforge_ocr.cli`. For editable OCR development install the sibling repository:

```sh
python -m pip install -e ../PaperForge-ocr
```

PNG previews need Pdfium. Release archives ship it beside the CLI; for source builds use `pdfium-render`'s library discovery (`PAPERFORGE_TRANS_PDFIUM=/path/to/pdfium.dll`) or have `pypdfium2` installed in the active Python environment (e.g. `python -m pip install pypdfium2`). Translation without previews is available with `--no-preview`.

The separate GUI is experimental and is not included in releases.

## Configure without prompts

`setup --non-interactive` never prompts. Each value resolves in this order: command-line flag, environment variable, existing config value, then default. Defaults are local Ollama at `http://127.0.0.1:11434/v1`, model `hy-mt2-translate:latest`, and OCR provider `paddleocr`.

Local Ollama (no translation API key):

```sh
paperforge-trans setup --non-interactive --ocr-provider mineru --skip-test --json
```

This selects local MinerU OCR, which does not need an OCR token. Install MinerU separately if needed. To use default PaddleOCR, provide its token as described below.

Cloud translation and PaddleOCR:

```sh
# Set secrets outside shell history where possible.
export PAPERFORGE_TRANS_BASE_URL="https://api.example.com/v1"
export PAPERFORGE_TRANS_MODEL="your-model"
export PAPERFORGE_TRANS_API_KEY="your-translation-key"
export PADDLEOCR_ACCESS_TOKEN="your-paddleocr-token"
paperforge-trans setup --non-interactive --json
```

For MinerU cloud OCR, use `--ocr-provider mineru-api` and `MINERU_API_KEY`, or pass `--ocr-token`. To set fields directly:

```sh
paperforge-trans setup --non-interactive \
  --base-url https://api.example.com/v1 --model your-model --api-key "$TRANSLATION_KEY" \
  --ocr-provider mineru-api --ocr-token "$MINERU_API_KEY" --skip-test --json
```

PaddleOCR token: [official Access Token page](https://aistudio.baidu.com/account/accessToken). MinerU API key: [official token management page](https://mineru.net/apiManage/token). Credentials may be passed through environment variables instead of command-line arguments to avoid exposing them in process listings.

By default, configuration is stored at `%APPDATA%\paperforge-trans\config.toml` (Windows), `~/Library/Application Support/paperforge-trans/config.toml` (macOS), or `$XDG_CONFIG_HOME/paperforge-trans/config.toml` / `~/.config/paperforge-trans/config.toml` (Linux). Override the location with `--config PATH` or `PAPERFORGE_TRANS_CONFIG`. Setup writes secrets to this local config with restrictive permissions where supported. `--skip-test` saves without checking the translation endpoint; otherwise setup tests translation and saves only if the test succeeds. `--json` writes one JSON object to stdout; it reports whether credentials are set, never their values.

Check readiness:

```sh
paperforge-trans doctor --json
```

`ok` requires the OCR runtime, a usable CJK font, and the Pdfium preview engine; `ready_to_translate` additionally requires the configured OCR provider credentials (or local MinerU), translation endpoint/key readiness, and a writable output directory. A complete release archive should report `ok: true`; add OCR credentials or pass `--bundle` with `--no-preview` as described in `doctor` warnings.

## Run and automate translation

```sh
paperforge-trans translate paper.pdf --output out --events --cancel-stdin
```

With `--events`, progress events are emitted as JSON Lines (one JSON object per line) on stdout. Send `cancel`, `stop`, or `q` on stdin to request cancellation when using `--cancel-stdin`. Keep stdout available to the event consumer; diagnostics go to stderr. Outputs are `translated.pdf`, `layout.json`, `translation.json` (including the actual `bundle_dir`), and `previews/page_NNN.png`.

Exit codes: `0` success; `1` setup/translation test or runtime failure; `2` required OCR credential missing during non-interactive setup; `130` interactive setup cancelled or translation cancelled via `--cancel-stdin`. Other argument errors are reported by the CLI parser.

## Release packaging

The Rust packager builds the zip after the Rust binary exists. From a source checkout:

```sh
cargo build --release --locked
python -m pip install -e ../PaperForge-ocr pyinstaller setuptools
cargo run --manifest-path packager/Cargo.toml --release --locked -- \
  --ocr-src ../PaperForge-ocr --fonts-dir build/fonts --outdir dist-desktop
```

It freezes the OCR sidecar under `ocr/`, copies the platform Pdfium library and fonts/licenses, then runs `--version`, `doctor --json`, and an offline mock translation with preview before zipping. Version comes from `Cargo.toml`.

## Troubleshooting

- `Connection refused` at the local endpoint: start Ollama and confirm the configured model is installed; check the URL with `paperforge-trans doctor --json`.
- Authentication or model errors with a hosted translation endpoint: verify the base URL, model identifier, and API key environment variable.
- Missing PaddleOCR or MinerU credentials: check the corresponding environment variable names and the official links above; run setup again after correcting them.
- `doctor --json` reports missing OCR/font/Pdfium: use a complete release archive; for source builds install the sibling PaperForge-ocr repository, set `PAPERFORGE_TRANS_FONT`/`PAPERFORGE_TRANS_PDFIUM`, or pass `--no-preview` if previews are not needed.
- On Windows, invoke `paperforge-trans.exe` from the extracted release directory if it is not on `PATH`.
