//! PaperForge-trans Rust core.
//!
//! Layout-preserving academic PDF translation built on PaperForge-ocr artifacts.
//! This crate is the standalone Rust replacement for the Python reference
//! implementation while keeping its CLI, JSON artifact, and event contracts.

pub mod bundle;
pub mod cli;
pub mod compose;
pub mod config;
pub mod layout;
pub mod layout_model;
pub mod live_layout;
pub mod mathrich;
pub mod models;
pub mod ocr;
pub mod pipeline;
pub mod preview;
pub mod translate;
pub mod typeset;
pub mod units;

pub use compose::{compose_pdf, compose_pdf_to_bytes};
pub use pipeline::{
    render_to_bytes, transform, RenderRequest, RenderResult, TransformRequest, TransformResult,
};
pub use typeset::FontPreset;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
