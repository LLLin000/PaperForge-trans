# Rune and the PaperForge-trans GUI

**Assessment date: 2026-12-17.** Recommendation: keep the native GUI on the existing `eframe`/`egui` path. Keep translation in the Python engine and preserve its CLI/artifact contract as the stable seam for the native shell, PaperForge host, and any future frontend. Rune can be useful later for user-authored automation, but it is not a replacement UI toolkit.

## What Rune is—and is not

Rune is an embeddable, dynamically compiled scripting language for Rust applications. Its official book describes its goal as adding user-editable scripts to an existing host; the project release page and crates.io list **0.14.2** (crates.io current at review; GitHub release published 2026-05-22). The book still characterizes Rune as early-days / not yet production-ready, and warns that compiler/runtime issues can include miscompilation. A versioned release is not itself a production-stability guarantee. Review the current book and release notes before adopting it for untrusted or user-supplied scripts.

Rune does have native modules for HTTP and JSON: `rune-modules` 0.14.2 exposes those as optional features, and its HTTP module can issue requests. Those are scripting/runtime capabilities—not a ready-made HTTP server or a desktop widget/rendering system. A Rune embedding still requires the Rust host to define and register the functions and types scripts may call. Calling the Python translation engine from scripts would therefore require an explicit host binding, process bridge, or service boundary; Rune does not replace the Python engine by itself.

Sources: [Rune project](https://github.com/rune-rs/rune), [crates.io `rune`](https://crates.io/crates/rune), [Rune release 0.14.2](https://github.com/rune-rs/rune/releases/tag/0.14.2), [Rune book](https://rune-rs.github.io/book/), [Rune `rune-modules` HTTP API](https://docs.rs/rune-modules/0.14.2/rune_modules/http/), [Rune `rune-modules` JSON API](https://docs.rs/rune-modules/0.14.2/rune_modules/json/).

## UI options (current project context)

| Option | What it provides | Fit here |
|---|---|---|
| **egui/eframe 0.38.1** | Immediate-mode Rust UI; eframe runs native apps (and supports web targets). Already selected in `gui/Cargo.toml`. | **Best now.** Lowest migration cost and retains a native Rust shell. |
| **Dioxus Desktop 0.7.12** | Dioxus virtual-DOM rendered through the platform WebView. | Viable if a web-style component model or shared web UI becomes a requirement; introduces a different UI model and WebView runtime. |
| **Tauri 2.13.1** | Rust application backend plus a system WebView frontend (WebView2 on Windows, WKWebView on macOS, WebKitGTK on Linux). | Viable for a web-technology frontend; not a native egui renderer, and adds frontend/tooling and bridge concerns. |
| **Slint 1.19.1** | Declarative UI toolkit with Rust integration and generated bindings. | A true Rust UI alternative, but replacing the in-progress egui shell is a rewrite rather than a Rune integration. |
| **GPUI** | Rust UI framework used by Zed; evolving framework with platform-specific setup. | Possible only after a deliberate framework evaluation; no advantage established for this form-and-preview application. |
| **Rune 0.14.2** | Embedded scripting runtime and native modules. | **Not a UI option.** Consider for optional scripting/automation only, after a concrete use case and sandbox review. |

Versions refer to official release pages/docs observed on the assessment date, not a guarantee of future compatibility. Sources: [eframe 0.38.1](https://docs.rs/eframe/0.38.1/eframe/), [egui](https://github.com/emilk/egui), [Dioxus 0.7.12 release](https://github.com/DioxusLabs/dioxus/releases/tag/v0.7.12), [Dioxus Desktop](https://github.com/DioxusLabs/dioxus/tree/main/packages/desktop), [Tauri 2.13.1 release](https://github.com/tauri-apps/tauri/releases/tag/tauri-v2.13.1), [Tauri architecture](https://v2.tauri.app/concept/architecture/), [Slint 1.19.1 release](https://github.com/slint-ui/slint/releases/tag/v1.19.1), [Slint](https://slint.dev/), [GPUI repository](https://github.com/zed-industries/gpui).

## Recommended architecture and integration seams

```text
PaperForge host / native egui frontend / future frontend
                  │
       CLI process + versioned files
                  │
     paperforge_trans Python engine
                  │
       paperforge-ocr DocumentBundle
```

Keep the Rust UI as a client, not the owner of translation logic. It starts the Python CLI as a child process, consumes stdout JSONL events, reads final artifacts, and keeps the UI responsive while work runs. PaperForge may use the same CLI or call the documented Python API where Python is already in-process. Future Rune scripts can orchestrate the CLI or call a small registered host API; do not make Rune a required dependency of the engine or UI.

### Contract to preserve

- **Invocation:** `python -m paperforge_trans translate <pdf> --bundle <bundle> --output <out> --from en --to zh --provider mock|ollama|openai --events` (also supports glossary/font/preview-pages/layout-only/no-preview). Resolve Python from `PAPERFORGE_TRANS_PYTHON`, falling back to `python`; pass paths as arguments, not interpolated shell text.
- **Streaming:** with `--events`, stdout is JSONL—one JSON object per line. Treat `event` as the discriminator; tolerate optional/unknown fields and keep stderr separate for diagnostics. Current event names include `layout_done`, `translate_start`, `translate_done`, `translated`, `typeset_done`, `composed`, `previews_done`, and `artifacts_written`. Events can carry duration/effect values; the terminal artifact event includes performance data. Keep event parsing in a small adapter so the UI does not depend on incidental engine internals.
- **Final results:** read `<out>/translation.json` for `performance.total_ms` and `performance.stages[]` (`stage`, `duration_ms`, `effect`), plus translation units and placement data. Read `<out>/layout.json` for the layout structure. Both schemas currently declare `schema_version: "0.1.0"`; consumers should inspect the version and handle unsupported versions explicitly.
- **Preview and deliverables:** discover `<out>/previews/page_*.png`; use `translated.pdf` for opening the result. Persist the PDF and translation mapping as required by the host; `.translation_cache.json` may be retained for resumable runs. Do not make a GUI-only preview format the engine interface.
- **Provider configuration:** set child-process environment only as needed. OpenAI uses `PAPERFORGE_TRANS_API_KEY` (fallback `OPENAI_API_KEY`), `PAPERFORGE_TRANS_BASE_URL`, and `PAPERFORGE_TRANS_MODEL`; Ollama uses `PAPERFORGE_TRANS_OLLAMA_URL` and `PAPERFORGE_TRANS_OLLAMA_MODEL`; concurrency uses `PAPERFORGE_TRANS_WORKERS`. Never persist API keys in GUI settings or artifacts.
- **Cancellation/lifecycle:** own the subprocess in the client, stream stdout/stderr off the UI thread, and define cancellation as terminating that child. If a future host embeds Python directly, retain an equivalent cancellable job interface rather than making the GUI wait synchronously.

### Optional local HTTP bridge

Do not add one preemptively: the CLI already works across process and language boundaries and supports streaming plus durable artifacts. If a remote or multi-client host later needs a service, add a localhost-only bridge that wraps this same engine contract, exposes job IDs/events/artifact paths, and explicitly handles authentication, cancellation, lifecycle, and schema versioning. Keep it an adapter, not a second translation API or an alternate source of truth.

Source for this project's current commands, environment variables, event/artifact schemas, and host integration: [`INTEGRATION.md`](INTEGRATION.md). Treat that document as authoritative; update it whenever the CLI contract changes.

## Decision and tradeoffs

**Decision:** implement the GUI in egui/eframe; do not introduce Rune into the GUI or engine path now. Preserve a process/artifact boundary. Revisit Rune only if PaperForge needs user-editable recipes, repeatable batch workflows, or host hooks that benefit from embedded scripting.

| Concern | Risk | Mitigation |
|---|---|---|
| GUI and CLI schema drift | UI silently misses progress or metrics. | One event adapter; version final JSON; document and test changes against CLI contract. |
| Child process/platform differences | Python lookup, quoting, termination, and stderr vary by OS. | Argument-vector spawn, configured Python executable, dedicated stream readers, explicit errors/cancel behavior. |
| Secrets | API keys leak through saved preferences, logs, or command lines. | Environment-only keys; redact environment/logs; never persist credentials. |
| Rune maturity and script authority | Runtime/compiler instability; scripts could read files, access network, or invoke arbitrary host functions. | Defer; if adopted, pin/version-gate, expose least-privilege host APIs, constrain capabilities, and assess trust/sandbox boundaries before loading user scripts. |
| Bridge becomes a second backend | Diverging job semantics and output behavior. | Introduce HTTP only for demonstrated multi-client needs; delegate to CLI/engine and share schemas. |

## Next steps

1. Finish the egui shell against `--events`; keep process management and JSON decoding outside rendering code.
2. Check final artifacts after process completion and populate performance cards, warnings, PDF action, and preview gallery from the output directory.
3. Keep host integration using the documented CLI or Python API; preserve shared schemas and provider environment variable behavior.
4. Add contract-level compatibility checks when the CLI/schema evolves, particularly for JSONL framing and `schema_version`.
5. Reassess Dioxus/Tauri/Slint only if product requirements call for WebView-based, cross-target web UI, or declarative native UI. Reassess Rune separately only when a specific script authoring/automation use case outweighs its maturity and security costs.