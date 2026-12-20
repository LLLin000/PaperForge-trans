# SDK Integration Contract

PaperForge-trans is an independent tool, but its **official external integration layer is `PaperForge-sdk`**:

- Repository: https://github.com/LLLin000/PaperForge-sdk
- SDK version: `0.1.2` (tag `v0.1.2`); protocol version: `0.1.0`
- Protocol docs: https://github.com/LLLin000/PaperForge-sdk/blob/v0.1.2/docs/protocol.md
- JSON Schema: https://github.com/LLLin000/PaperForge-sdk/blob/v0.1.2/protocol/paperforge-protocol-0.1.0.schema.json

The SDK does **not** import this Python package. It invokes the stable
`paperforge-trans` CLI and consumes JSONL events plus output files.

## Mandatory rules for future development

1. **Expose user-facing capabilities through the CLI contract.** New externally useful
   options, events, output files/fields, or cancellation behavior must be reflected in
   `docs/SDK.md` and added to the `PaperForge-sdk` trans adapter
   (`src/adapters/trans.rs`), protocol docs, and tests.
2. **Preserve the existing contract.** Keep `--version`, command names, flags, event
   names, output filenames/JSON fields, and exit-code semantics stable. Additive changes
   are preferred; breaking changes require a coordinated SDK/protocol version bump.
3. **Keep stdout machine-only with `--events`.** stdout is JSONL events; human-readable
   warnings and errors go to stderr. `translation.json` is the authoritative structured
   result for warnings/performance.
4. **Never print secrets.** API keys and OCR tokens must not appear in events, warnings,
   `translation.json`, layout JSON, or logs. Secrets may be passed by CLI flags/env for
   transport but must not be persisted into outputs by the tool or SDK.
5. **Version independently.** `tool_version` reported by the SDK comes from
   `paperforge-trans --version`; SDK/protocol versions are independent.
6. **Do not add a second SDK inside this repo.** The developer-facing SDK lives only in
   `PaperForge-sdk`; this repo owns translation runtime and CLI behavior.

## Current SDK 0.1.2 / protocol 0.1.0 contract

Tool name: `trans`. Operations: `trans.translate`, `trans.doctor`.

Commands used by the SDK:

```text
paperforge-trans translate <pdf> --output <dir> --events --cancel-stdin
  [--provider openai|ollama|mock] [--base-url ...] [--model ...]
  [--config <path>] [--ocr-provider <name>]
  [--ocr-config-file <path> | --ocr-config <json>] [--from <lang>] [--to <lang>]
  [--bundle <bundle_dir>] [--glossary <path>] [--font <path>]
  [--layout-only] [--no-preview] [--preview-pages 1,2]

paperforge-trans doctor --json [--config <path>] [--base-url <url>] [--model <name>] [--output <dir>]
```

For `trans.translate`, `input.path` (or `input.pdf`) is the source PDF and `output_dir` is required.
When `ocr_provider_config` is supplied and the CLI advertises `--ocr-config-file`, the SDK writes a temporary JSON file (cleaned up after the run) instead of passing secrets on the command line.
For `trans.doctor`, optional options are `config_path`, `base_url`, `model`, and `output` (or `output_dir`).

### Events (stdout JSONL)

Each line is a JSON object with an `event` field. The SDK maps them to unified stages:

| CLI event | SDK stage | SDK state |
|---|---|---|
| `ocr_start` | `ocr` | `started` |
| `ocr_progress` | `ocr` | `progress` |
| `ocr_done` | `ocr` | `done` |
| `layout_done` | `layout` | `done` |
| `translate_start` | `translate` | `started` |
| `translate_progress` | `translate` | `progress` |
| `translate_done`, `translated` | `translate` | `done` |
| `typeset_done` | `typeset` | `done` |
| `composed` | `compose` | `done` |
| `previews_done` | `preview` | `done` |
| `artifacts_written` | `artifacts` | `done` |
| `cancelled` | `run` | `cancelled` |

Keep these event names and payload fields (`duration_ms`, `effect`, counts, provider,
etc.) backward compatible. New events are allowed; SDK adapter must map them explicitly.

### Output files and structured fields

- `translated.pdf` — absent with `--layout-only`; SDK role `translated_pdf`.
- `layout.json` — SDK role `layout_json`.
- `translation.json` — SDK role `translation_json`; authoritative fields consumed by SDK:
  `schema_version`, `doc_id`, `source_pdf`, `bundle_dir` (actual OCR bundle path, including
  auto-renamed `ocr_bundle_<hash>`), `source_lang`, `target_lang`, `provider`,
  `layout_scale`, `extension_pages`, `overflow`, `warnings`, `performance.total_ms`,
  `performance.stages`.
- `previews/page_*.png` — SDK role `preview_png` (one artifact per file).
- `<output>/ocr_bundle` or the `--bundle` directory — SDK role `document_bundle` when
  `bundle.manifest.json` exists.

### Exit codes and cancellation

- `0` success.
- `130` cancelled (the SDK also passes `--cancel-stdin` and treats the cancellation flag
  as authoritative; cancellation grace is 3 seconds).
- Other non-zero: failure; stderr is captured and mapped to protocol error codes.
- If not `--layout-only` and `translated.pdf` is missing after exit 0, the SDK returns
  `partial` with a warning.

### SDK option mapping notes

- OCR provider selection, credentials, and status belong to PaperForge-ocr
  (`ocr.providers` / `ocr.doctor` operations in the SDK); trans accepts only
  `--ocr-provider` / `--ocr-config` / `--ocr-config-file` as opaque pass-through.
  **Migration note (`ocr_token` removed):** earlier experimental builds accepted an
  `ocr_token` setting in GUI/config. That field has been removed from the trans contract
  and SDK runner; configure OCR credentials exclusively via PaperForge-ocr environment
  variables (`PADDLEOCR_ACCESS_TOKEN` / `PADDLEOCR_API_TOKEN`, `MINERU_API_KEY`, etc.).
- SDK `api_key` is passed via child environment `PAPERFORGE_TRANS_API_KEY`, never as a
  command-line argument. The CLI still accepts `--api-key` for direct human use, but
  SDK/host integrations must prefer config or environment.
- SDK `glossary` object values are written to a temporary JSON file and removed after the
  run; string values are treated as a path.
- SDK `preview`, `preview_pages`, `layout_only`, `font_path`/`font`, `ocr_provider_config`,
  `source_lang`, `target_lang`, `bundle_dir`, `config_path`, `base_url`, `model`,
  `provider` map to the CLI flags above; `api_key` maps to the environment variable
  `PAPERFORGE_TRANS_API_KEY`.
- `paperforge-trans setup` writes translation settings only; use
  `paperforge-ocr providers --json` / `paperforge-ocr doctor --json` for OCR
  readiness and credentials.

## Change checklist

When changing this repo's CLI/JSON/event contract:

- [ ] Update `docs/SDK.md` and the matching section in `PaperForge-sdk/docs/protocol.md`
      and JSON Schema if the envelope changes.
- [ ] Update `PaperForge-sdk` adapter (`src/adapters/trans.rs`) and its tests.
- [ ] Run this repo's tests/lint and `PaperForge-sdk` `cargo test` / `cargo clippy --all-targets -- -D warnings`.
- [ ] Confirm `paperforge-trans --version` still reports the runtime version correctly.
