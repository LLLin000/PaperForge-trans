# PaperForge-trans Agent Rules

## SDK Contract (mandatory)

`PaperForge-sdk` (https://github.com/LLLin000/PaperForge-sdk) is the official integration
layer for PaperForge-trans. Read [`docs/SDK.md`](docs/SDK.md) before changing CLI flags,
event names, output files, JSON schemas, exit codes, or cancellation behavior.

- Any externally visible capability must be exposed through the CLI JSON/JSONL contract
  and mirrored in the `PaperForge-sdk` trans adapter, protocol docs, and tests.
- Consumers must not import internal Python modules or parse human-readable stdout.
- Preserve `--version`, existing flags/events/files/fields; breaking changes require a
  coordinated SDK/protocol version bump.
- Keep stdout machine-only in `--events`/`--json` modes; diagnostics and warnings go to
  stderr. Never print API keys or OCR tokens.

## Key References

- `docs/SDK.md` — SDK `0.1.0` (`PaperForge-sdk v0.3.1`) external contract and change checklist.
- `docs/INTEGRATION.md` — translation artifact and host integration contract.
- `docs/LAYOUT_ENGINE_DESIGN.md` — unified dynamic layout & typesetting engine architecture.
- `CHANGELOG.md` — release history (`v0.1.4`–`v0.4.4`).
- `docs/archive/` — historical Python-era design notes, audits, and table research (reference only).
