//! PNG page previews using the system/pypdfium2 Pdfium library via pdfium-render.
//!
//! printpdf's built-in SVG renderer drops glyph positioning for CJK overlays and
//! many source PDF fonts, so previews are rendered by Pdfium directly. The
//! library is discovered from an explicit override, beside the executable, or
//! from the installed PaperForge-ocr Python environment (`pypdfium2_raw`).

use pdfium_render::prelude::{PdfRenderConfig, Pdfium};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};

static PDFIUM: OnceLock<Pdfium> = OnceLock::new();
static PDFIUM_INIT: Mutex<()> = Mutex::new(());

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

fn python_library_path() -> Option<PathBuf> {
    let script = "import pathlib,pypdfium2_raw\np=pathlib.Path(pypdfium2_raw.__file__).parent\nnames={'pdfium.dll','libpdfium.so','pdfium.so','libpdfium.dylib','pdfium.dylib'}\nfor f in p.rglob('*'):\n    if f.is_file() and f.name.lower() in names:\n        print(f)\n        break";
    let mut programs: Vec<String> = Vec::new();
    if let Ok(python) = std::env::var("PAPERFORGE_TRANS_PYTHON") {
        if !python.trim().is_empty() {
            programs.push(python.trim().to_string());
        }
    }
    programs.push("python".to_string());
    programs.push("python3".to_string());
    for program in programs {
        let Ok(output) = Command::new(&program).args(["-c", script]).output() else {
            continue;
        };
        if !output.status.success() {
            continue;
        }
        let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if !text.is_empty() {
            let path = PathBuf::from(text);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

fn candidate_libraries() -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = Vec::new();
    for key in [
        "PAPERFORGE_TRANS_PDFIUM",
        "PDFIUM_PATH",
        "PDFIUM_LIBRARY_PATH",
    ] {
        if let Ok(value) = std::env::var(key) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                let path = PathBuf::from(trimmed);
                if path.is_file() {
                    paths.push(path);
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
                // Frozen OCR sidecar (PyInstaller onedir) also carries Pdfium.
                if let Some(found) = find_library_under(&parent.join("ocr"), name, 4) {
                    paths.push(found);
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
    if let Some(path) = python_library_path() {
        paths.push(path);
    }
    paths
}

fn find_library_under(dir: &Path, name: &str, depth: usize) -> Option<PathBuf> {
    if depth == 0 || !dir.is_dir() {
        return None;
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path.is_file() {
            if path
                .file_name()
                .and_then(|value| value.to_str())
                .is_some_and(|value| value.eq_ignore_ascii_case(name))
            {
                return Some(path);
            }
        } else if let Some(found) = find_library_under(&path, name, depth - 1) {
            return Some(found);
        }
    }
    None
}

/// Whether a Pdfium-backed preview engine can be initialized.
pub fn preview_engine_available() -> bool {
    pdfium().is_ok()
}

fn pdfium() -> Result<&'static Pdfium, String> {
    if let Some(instance) = PDFIUM.get() {
        return Ok(instance);
    }
    let _guard = PDFIUM_INIT
        .lock()
        .map_err(|_| "PDF preview engine lock poisoned".to_string())?;
    if let Some(instance) = PDFIUM.get() {
        return Ok(instance);
    }
    let mut errors: Vec<String> = Vec::new();
    for path in candidate_libraries() {
        match Pdfium::bind_to_library(&path) {
            Ok(bindings) => {
                let _ = PDFIUM.set(Pdfium::new(bindings));
                if let Some(instance) = PDFIUM.get() {
                    return Ok(instance);
                }
            }
            Err(error) => errors.push(format!("{}: {error}", path.display())),
        }
    }
    match Pdfium::bind_to_system_library() {
        Ok(bindings) => {
            let _ = PDFIUM.set(Pdfium::new(bindings));
            if let Some(instance) = PDFIUM.get() {
                return Ok(instance);
            }
        }
        Err(error) => errors.push(format!("system library: {error}")),
    }
    Err(format!(
        "PDF preview engine unavailable (install pypdfium2/pdfium, place pdfium beside the executable, or set PAPERFORGE_TRANS_PDFIUM){}",
        if errors.is_empty() {
            String::new()
        } else {
            format!(": {}", errors.join("; "))
        }
    ))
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

fn render_previews_python(
    pdf_path: &Path,
    output_dir: &Path,
    pages: Option<&[u32]>,
    dpi: f64,
) -> Result<Vec<PathBuf>, String> {
    let script = "import sys, pathlib, pypdfium2 as pdfium\npdf=pdfium.PdfDocument(sys.argv[1])\nout=pathlib.Path(sys.argv[2]); out.mkdir(parents=True, exist_ok=True)\ndpi=float(sys.argv[3]); spec=sys.argv[4]; total=len(pdf)\npages=[int(x) for x in spec.split(',') if x] if spec else list(range(1,min(total,2)+1))\nfor n in pages:\n    if n < 1 or n > total: continue\n    img=pdf[n-1].render(scale=dpi/72).to_pil()\n    p=out/f'page_{n:03}.png'; img.save(p); print(str(p.resolve()))";
    let spec = pages
        .map(|values| {
            values
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(",")
        })
        .unwrap_or_default();
    let mut programs: Vec<String> = Vec::new();
    if let Ok(python) = std::env::var("PAPERFORGE_TRANS_PYTHON") {
        if !python.trim().is_empty() {
            programs.push(python.trim().to_string());
        }
    }
    programs.push("python".to_string());
    programs.push("python3".to_string());
    let mut last_error = String::new();
    for program in programs {
        match Command::new(&program)
            .args(["-c", script])
            .arg(pdf_path)
            .arg(output_dir)
            .arg(dpi.to_string())
            .arg(&spec)
            .output()
        {
            Ok(output) if output.status.success() => {
                let paths: Vec<PathBuf> = String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .map(PathBuf::from)
                    .collect();
                if !paths.is_empty() || pages.is_none() {
                    return Ok(paths);
                }
            }
            Ok(output) => {
                last_error = String::from_utf8_lossy(&output.stderr).trim().to_string();
            }
            Err(error) => last_error = error.to_string(),
        }
    }
    Err(if last_error.is_empty() {
        "pypdfium2/Pillow not available".to_string()
    } else {
        last_error
    })
}

/// Render `pages` (1-based) of `pdf_path` to `output_dir/page_NNN.png`.
/// `pages=None` renders the first two pages (or fewer). Returns written paths.
pub fn render_previews(
    pdf_path: &Path,
    output_dir: &Path,
    pages: Option<&[u32]>,
    dpi: f64,
) -> Result<Vec<PathBuf>, String> {
    if !dpi.is_finite() || dpi <= 0.0 {
        return Err(format!("invalid dpi: {dpi}"));
    }
    let engine = match pdfium() {
        Ok(engine) => engine,
        Err(error) => {
            return render_previews_python(pdf_path, output_dir, pages, dpi).map_err(|fallback| {
                format!("{error}; Python pypdfium2 fallback failed: {fallback}")
            });
        }
    };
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
        assert!(w >= 90 && w <= 120, "unexpected preview width {w}");
        assert!(h >= 130 && h <= 160, "unexpected preview height {h}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_pdf_is_error() {
        let r = render_previews(Path::new("no-such-file.pdf"), Path::new("."), None, 110.0);
        assert!(r.is_err());
    }
}
