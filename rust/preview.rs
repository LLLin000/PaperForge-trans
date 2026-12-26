//! PNG page previews using native `libpdfium` via `pdfium-render`.
//!
//! printpdf's built-in SVG renderer drops glyph positioning for CJK overlays and
//! many source PDF fonts, so previews are rendered by Pdfium directly. The
//! shared library (`libpdfium.so` / `libpdfium.dylib` / `pdfium.dll`) is
//! discovered from an explicit environment variable (`PAPERFORGE_TRANS_PDFIUM`,
//! `PAPERFORGE_PDFIUM_PATH`, `PDFIUM_PATH`, `PDFIUM_LIBRARY_PATH`), beside the
//! executable, in the current directory, or from the system library search path.

use pdfium_render::prelude::{PdfRenderConfig, Pdfium};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static PDFIUM: OnceLock<Result<Pdfium, String>> = OnceLock::new();
const MAX_PREVIEW_DPI: f64 = 400.0;

fn platform_library_names() -> &'static [&'static str] {
    #[cfg(target_os = "windows")]
    {
        &["pdfium.dll"]
    }
    #[cfg(target_os = "macos")]
    {
        &["libpdfium.dylib", "pdfium.dylib"]
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        &["libpdfium.so", "pdfium.so"]
    }
}

fn candidate_libraries() -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = Vec::new();
    for key in [
        "PAPERFORGE_TRANS_PDFIUM",
        "PAPERFORGE_PDFIUM_PATH",
        "PDFIUM_PATH",
        "PDFIUM_LIBRARY_PATH",
    ] {
        if let Ok(value) = std::env::var(key) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                let path = PathBuf::from(trimmed);
                if path.is_file() {
                    paths.push(path);
                } else if path.is_dir() {
                    for name in platform_library_names() {
                        let candidate = path.join(name);
                        if candidate.is_file() {
                            paths.push(candidate);
                        }
                    }
                }
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            for name in platform_library_names() {
                let path = parent.join(name);
                if path.is_file() {
                    paths.push(path);
                }
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        for name in platform_library_names() {
            let path = cwd.join(name);
            if path.is_file() {
                paths.push(path);
            }
        }
    }
    paths
}

/// Whether a Pdfium-backed preview engine can be initialized.
pub fn preview_engine_available() -> bool {
    pdfium().is_ok()
}

fn init_pdfium() -> Result<Pdfium, String> {
    let mut errors: Vec<String> = Vec::new();
    for path in candidate_libraries() {
        match Pdfium::bind_to_library(&path) {
            Ok(bindings) => return Ok(Pdfium::new(bindings)),
            Err(error) => errors.push(format!("{}: {error}", path.display())),
        }
    }
    match Pdfium::bind_to_system_library() {
        Ok(bindings) => return Ok(Pdfium::new(bindings)),
        Err(error) => errors.push(format!("system library: {error}")),
    }
    Err(format!(
        "PDF preview engine unavailable (place {} beside the executable, install system libpdfium, or set PAPERFORGE_TRANS_PDFIUM / PAPERFORGE_PDFIUM_PATH){}",
        platform_library_names()[0],
        if errors.is_empty() {
            String::new()
        } else {
            format!(": {}", errors.join("; "))
        }
    ))
}

fn pdfium() -> Result<&'static Pdfium, String> {
    PDFIUM
        .get_or_init(init_pdfium)
        .as_ref()
        .map_err(Clone::clone)
}

fn write_png(path: &Path, rgba: &[u8], width: u32, height: u32) -> Result<(), String> {
    let file = std::fs::File::create(path)
        .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    let writer = BufWriter::new(file);
    let mut encoder = png::Encoder::new(writer, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut w = encoder
        .write_header()
        .map_err(|e| format!("PNG header failed for {}: {e}", path.display()))?;
    w.write_image_data(rgba)
        .map_err(|e| format!("PNG write failed for {}: {e}", path.display()))?;
    Ok(())
}

/// Render `pages` (1-based) of `pdf_path` to `output_dir/page_NNN.png`.
/// `pages=None` renders the first two pages (or fewer). Returns written paths.
pub fn render_previews(
    pdf_path: &Path,
    output_dir: &Path,
    pages: Option<&[u32]>,
    dpi: f64,
) -> Result<Vec<PathBuf>, String> {
    let dpi = if dpi.is_finite() && dpi > 0.0 {
        dpi.min(MAX_PREVIEW_DPI)
    } else {
        110.0
    };
    let engine = pdfium()?;
    let doc = engine
        .load_pdf_from_file(pdf_path, None)
        .map_err(|error| format!("cannot read {}: {error}", pdf_path.display()))?;
    let total = doc.pages().len() as u32;
    let targets: Vec<u32> = match pages {
        Some(list) if !list.is_empty() => list.to_vec(),
        _ => (1..=total.min(2)).collect(),
    };
    std::fs::create_dir_all(output_dir)
        .map_err(|error| format!("cannot create {}: {error}", output_dir.display()))?;
    let scale = (dpi / 72.0) as f32;
    let mut written = Vec::new();
    for page_no in targets {
        if page_no < 1 || page_no > total {
            continue;
        }
        let page = doc
            .pages()
            .get((page_no - 1) as i32)
            .map_err(|error| format!("cannot open page {page_no}: {error}"))?;
        let bitmap = page
            .render_with_config(&PdfRenderConfig::new().scale_page_by_factor(scale))
            .map_err(|error| format!("page {page_no} render failed: {error}"))?;
        let width = bitmap.width() as u32;
        let height = bitmap.height() as u32;
        let rgba = bitmap.as_rgba_bytes();
        let out_path = output_dir.join(format!("page_{page_no:03}.png"));
        write_png(&out_path, &rgba, width, height)?;
        written.push(out_path);
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use printpdf::{Mm, PdfDocument, PdfPage, PdfSaveOptions, Pt};

    #[test]
    fn renders_blank_page_png() {
        if !preview_engine_available() {
            eprintln!("skipping renders_blank_page_png: libpdfium not available in test env");
            return;
        }
        let mut doc = PdfDocument::new("preview-test");
        doc.pages.push(PdfPage::new(
            Mm::from(Pt(100.0)),
            Mm::from(Pt(140.0)),
            Vec::new(),
        ));
        let mut warnings = Vec::new();
        let bytes = doc.save(&PdfSaveOptions::default(), &mut warnings);
        let dir = std::env::temp_dir().join("pftrans_preview_test");
        std::fs::create_dir_all(&dir).unwrap();
        let pdf = dir.join("blank.pdf");
        std::fs::write(&pdf, &bytes).unwrap();
        let out = render_previews(&pdf, &dir, None, 72.0).unwrap();
        assert_eq!(out.len(), 1);
        let data = std::fs::read(&out[0]).unwrap();
        assert_eq!(&data[..8], b"\x89PNG\r\n\x1a\n");
        let decoder = png::Decoder::new(std::io::Cursor::new(&data));
        let reader = decoder.read_info().unwrap();
        let info = reader.info();
        let (w, h) = (info.width, info.height);
        assert!((90..=120).contains(&w), "unexpected preview width {w}");
        assert!((130..=160).contains(&h), "unexpected preview height {h}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_pdf_is_error() {
        let r = render_previews(Path::new("no-such-file.pdf"), Path::new("."), None, 110.0);
        assert!(r.is_err());
    }
}
