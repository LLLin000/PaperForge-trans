# Installation and headless use (v0.1.4)

## Install the CLI

Download the `PaperForge-trans-v<version>-<os>-<arch>.zip` asset from [GitHub Releases](https://github.com/LLLin000/PaperForge-trans/releases), choosing Windows, macOS, or Linux and the matching CPU architecture. Extract the complete archive and run `paperforge-trans.exe` on Windows or `paperforge-trans` on macOS/Linux from the extracted directory (or add that directory to `PATH`). No Python installation is needed for release archives.

Release archives contain the Rust CLI (`paperforge-trans(.exe)`), the Pdfium library used for PNG previews (`pdfium.dll`, `libpdfium.so`, or `libpdfium.dylib`), the frozen PaperForge-ocr runtime under `ocr/` (`ocr/paperforge-ocr(.exe)` plus its `_internal/` files), `fonts/`, README/INSTALLATION, `THIRD_PARTY_NOTICES.md`, and the OCR/trans licenses. The CLI discovers `ocr/` and the Pdfium library automatically; keep the extracted directory structure intact.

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

`setup --non-interactive` never prompts and configures **translation only**. Each translation value resolves in this order: command-line flag, environment variable, existing config value, then default. Defaults are local Ollama at `http://127.0.0.1:11434/v1` and model `hy-mt2-translate:latest`.

OCR provider selection, credentials, readiness, and status belong to PaperForge-ocr. `paperforge-trans` only forwards `--ocr-provider` / `--ocr-config` / `--ocr-config-file` to PaperForge-ocr (or reuses `--bundle`); OCR credentials are read by the OCR provider from its own environment variables and are never stored in the trans config.

Local Ollama:

```sh
paperforge-trans setup --non-interactive --skip-test --json
```

Cloud translation:

```sh
# Set secrets outside shell history where possible.
export PAPERFORGE_TRANS_BASE_URL="https://api.example.com/v1"
export PAPERFORGE_TRANS_MODEL="your-model"
export PAPERFORGE_TRANS_API_KEY="your-translation-key"
paperforge-trans setup --non-interactive --json
```

Direct flags:

```sh
paperforge-trans setup --non-interactive \
  --base-url https://api.example.com/v1 --model your-model --api-key "$TRANSLATION_KEY" \
  --skip-test --json
```

Configure OCR separately for PaperForge-ocr, then inspect status (from the extracted release directory):

```sh
# macOS / Linux
./ocr/paperforge-ocr providers --json   # capabilities + ready/state/reason/credential_env/help_url
./ocr/paperforge-ocr doctor --json      # runtime, models, provider_status

# Windows PowerShell
.\ocr\paperforge-ocr.exe providers --json
.\ocr\paperforge-ocr.exe doctor --json
```

Typical OCR environment variables: PaddleOCR `PADDLEOCR_ACCESS_TOKEN` / `PADDLEOCR_API_TOKEN` ([official Access Token page](https://aistudio.baidu.com/account/accessToken)); MinerU cloud `MINERU_API_KEY` or `MINERU_ACCESS_KEY` + `MINERU_SECRET_KEY` ([official token page](https://mineru.net/apiManage/token)); local MinerU requires its SDK/CLI. Pass a provider explicitly with `paperforge-trans translate ... --ocr-provider mineru-api` (and optional `--ocr-config-file <path>` for secret-safe JSON config) when needed; otherwise PaperForge-ocr chooses its default for the source.

By default, translation configuration is stored at `%APPDATA%\paperforge-trans\config.toml` (Windows), `~/Library/Application Support/paperforge-trans/config.toml` (macOS), or `$XDG_CONFIG_HOME/paperforge-trans/config.toml` / `~/.config/paperforge-trans/config.toml` (Linux). Override the location with `--config PATH` or `PAPERFORGE_TRANS_CONFIG`. Setup writes the translation API key to this local config with `0600` permissions on Unix (Windows relies on user-profile ACLs). `--skip-test` saves without checking the translation endpoint; otherwise setup tests translation and saves only if the test succeeds. `--json` writes one JSON object to stdout; it reports whether the translation API key is set, never its value.

Check readiness:

```sh
paperforge-trans doctor --json
```

`ok` requires the OCR runtime, a usable CJK font, and the Pdfium preview engine; `ready_to_translate` additionally requires `ok`, translation endpoint/key readiness, and a writable output directory. `checks.ocr_provider_status` is the delegated snapshot from PaperForge-ocr; inspect or configure OCR with `./ocr/paperforge-ocr providers --json` / `./ocr/paperforge-ocr doctor --json` (Windows: `.\ocr\paperforge-ocr.exe`). A complete release archive should report `ok: true`; pass `--bundle` with `--no-preview` if previews are not needed.

## Run and automate translation

```sh
paperforge-trans translate paper.pdf --output out --events --cancel-stdin
```

With `--events`, progress events are emitted as JSON Lines (one JSON object per line) on stdout. Send `cancel`, `stop`, or `q` on stdin to request cancellation when using `--cancel-stdin`. Keep stdout available to the event consumer; diagnostics go to stderr. Outputs are `translated.pdf`, `layout.json`, `translation.json` (including the actual `bundle_dir`), and `previews/page_*.png` (e.g. `previews/page_001.png`).

Exit codes: `0` success; `1` setup/translation test or runtime failure; `130` interactive setup cancelled or translation cancelled via `--cancel-stdin`. Other argument errors are reported by the CLI parser.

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
- Missing PaddleOCR or MinerU credentials: run `./ocr/paperforge-ocr providers --json` (Windows: `.\ocr\paperforge-ocr.exe providers --json`) and set the environment variables listed in `credential_env` (or fix the local MinerU install); then run `./ocr/paperforge-ocr doctor --json`.
- `doctor --json` reports missing OCR/font/Pdfium: use a complete release archive; for source builds install the sibling PaperForge-ocr repository, set `PAPERFORGE_TRANS_FONT`/`PAPERFORGE_TRANS_PDFIUM`, or pass `--no-preview` if previews are not needed.
- On Windows, invoke `paperforge-trans.exe` from the extracted release directory if it is not on `PATH`.
