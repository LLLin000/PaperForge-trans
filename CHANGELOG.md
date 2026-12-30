# Changelog

All notable changes to `PaperForge-trans` are documented in this file.

## [0.4.4] - 2026-12-28

### Changed
- Completed **Zero-Python Rust-only** refactor: removed legacy Python `src/paperforge_trans` runtime and `ocr/` PyInstaller bundling; `paperforge-trans` discovers and reuses sibling/`PATH` native `paperforge-ocr-rs` directly.
- Switched `Cargo.toml` and `gui/Cargo.toml` `paperforge-sdk` dependency from relative path to `git = "https://github.com/LLLin000/PaperForge-sdk", tag = "v0.3.1"` for standalone builds.
- Hardened Page-1 academic title/abstract layout and updated documentation for the 4-target release matrix (`windows-x86_64`, `linux-x86_64`, `macos-aarch64`, `macos-x86_64`).

## [0.4.3] - 2026-12-26

### Fixed
- Resolved QA P0/P1/P2 blockers across OCR intake, layout, math-rich text, translation, typesetting, and PDF composition.

## [0.4.2] - 2026-12-25

### Fixed
- Streamed per-task translation progress, incremental crash-safe cache flush, clean `--cache-out`, and automatic loopback no-proxy for local Ollama.

## [0.4.1] - 2026-12-24

### Fixed
- Eliminated stray CID/hyphen glyphs, duplicate heading bars, and restored plain Vancouver superscripts; removed legacy unused `live_layout` module.

## [0.4.0] - 2026-12-24

### Added
- Publication typography aesthetics and safe in-place table translation.

## [0.3.1] - 2026-12-23

### Fixed
- Anchored `callout_box`, recognized trailing superscript citations in `sentence_end_re`, and balanced twin columns.

## [0.3.0] - 2026-12-23

### Added
- CLReq publication typography engine v2 and 6.4 KB pure-Rust neural layout model.

## [0.2.3] - 2026-12-22

### Added
- Good-Rag DP widow-free line breaking, CIDFont erasure fix, drop-cap guard, and rule-safe margins.

## [0.2.2] - 2026-12-22

### Fixed
- Eliminated cross-page `block_id` collisions, OCR-merged duplicates, and local-MT batch fallbacks.

## [0.2.1] - 2026-12-22

### Added
- Scheme A zero-network in-memory `render` command (`--stdout` / `-o <pdf> --json`), canonical translation cache (`--cache-in` / `--cache-out`), and 4 cross-platform Chinese font presets (`medium_serif`, `editorial_serif`, `classic_song`, `modern_sans`) aligned with `PaperForge-sdk v0.3.1`.

## [0.2.0] - 2026-12-21

### Added
- Unified live translation layout IR engine and incremental layout pipeline.

## [0.1.5] - 2026-12-20

### Fixed
- Aligned with `PaperForge-sdk v0.2.1`, fixed typeset anchor overflow, and hardened CLI/GUI/packager.

## [0.1.4] - 2026-12-19

### Added
- Rust rewrite release on `PaperForge-sdk v0.1.2` with hardened core, experimental Rune GUI, and Rust packager.
