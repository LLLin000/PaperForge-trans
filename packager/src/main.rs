use std::env;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use sha2::{Digest, Sha256};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

struct Options {
    outdir: PathBuf,
    ocr_src: PathBuf,
    fonts_dir: PathBuf,
    python: String,
    binary: Option<PathBuf>,
}

fn usage() -> ! {
    eprintln!(
        "Usage: paperforge-trans-packager [--outdir DIR] [--ocr-src DIR] [--fonts-dir DIR]\n\
         \x20 [--python EXE] [--binary PATH]"
    );
    std::process::exit(2);
}

fn parse_args() -> Options {
    let root = repo_root();
    let mut opts = Options {
        outdir: root.join("dist-desktop"),
        ocr_src: env::var_os("PAPERFORGE_OCR_SRC")
            .map(PathBuf::from)
            .unwrap_or_else(|| root.parent().unwrap_or(&root).join("PaperForge-ocr")),
        fonts_dir: root.join("build").join("fonts"),
        python: env::var("PAPERFORGE_TRANS_PYTHON").unwrap_or_else(|_| {
            if cfg!(windows) {
                "python".into()
            } else {
                "python3".into()
            }
        }),
        binary: env::var_os("PAPERFORGE_TRANS_BIN").map(PathBuf::from),
    };
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |name: &str| args.next().unwrap_or_else(|| usage_named(name));
        match arg.as_str() {
            "--outdir" => opts.outdir = PathBuf::from(value("--outdir")),
            "--ocr-src" => opts.ocr_src = PathBuf::from(value("--ocr-src")),
            "--fonts-dir" => opts.fonts_dir = PathBuf::from(value("--fonts-dir")),
            "--python" => opts.python = value("--python"),
            "--binary" => opts.binary = Some(PathBuf::from(value("--binary"))),
            "-h" | "--help" => usage(),
            other => {
                eprintln!("Unknown argument: {other}");
                usage();
            }
        }
    }
    opts.outdir = absolute(opts.outdir);
    opts.ocr_src = absolute(opts.ocr_src);
    opts.fonts_dir = absolute(opts.fonts_dir);
    if let Some(binary) = opts.binary {
        opts.binary = Some(absolute(binary));
    }
    opts
}

fn usage_named(name: &str) -> ! {
    eprintln!("Missing value for {name}");
    usage();
}

fn absolute(path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else {
        env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("packager lives inside the repository")
        .to_path_buf()
}

fn run(mut command: Command) -> Result<(), String> {
    let label = format!("{command:?}");
    let status = command
        .status()
        .map_err(|error| format!("{label}: {error}"))?;
    if !status.success() {
        return Err(format!("{label} failed with {status}"));
    }
    Ok(())
}

fn cargo_package_version(manifest_path: &Path) -> Result<String, String> {
    let text = fs::read_to_string(manifest_path)
        .map_err(|e| format!("{}: {e}", manifest_path.display()))?;
    let mut in_package = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_package = trimmed == "[package]";
            continue;
        }
        if in_package && trimmed.starts_with("version") {
            if let Some(value) = trimmed.split('"').nth(1) {
                return Ok(value.to_string());
            }
        }
    }
    Err(format!(
        "could not read [package].version from {}",
        manifest_path.display()
    ))
}

fn project_version(root: &Path) -> Result<String, String> {
    cargo_package_version(&root.join("Cargo.toml"))
}

fn verify_versions(root: &Path) -> Result<String, String> {
    let version = project_version(root)?;
    if let Some(python_version) = pyproject_version(root) {
        if python_version != version {
            return Err(format!(
                "version mismatch: Cargo.toml has {version}, pyproject.toml has {python_version}; keep them aligned before packaging"
            ));
        }
    }
    for rel in ["gui/Cargo.toml", "packager/Cargo.toml"] {
        let path = root.join(rel);
        if path.is_file() {
            let sub_version = cargo_package_version(&path)?;
            if sub_version != version {
                return Err(format!(
                    "version mismatch: Cargo.toml has {version}, {rel} has {sub_version}; keep them aligned before packaging"
                ));
            }
        }
    }
    Ok(version)
}

fn pyproject_version(root: &Path) -> Option<String> {
    let text = fs::read_to_string(root.join("pyproject.toml")).ok()?;
    let mut in_project = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_project = trimmed == "[project]";
            continue;
        }
        if in_project && trimmed.starts_with("version") {
            return trimmed.split('"').nth(1).map(ToString::to_string);
        }
    }
    None
}

fn os_name() -> &'static str {
    match env::consts::OS {
        "macos" => "macos",
        "windows" => "windows",
        other => other,
    }
}

fn arch_name() -> &'static str {
    match env::consts::ARCH {
        "x86_64" => "x86_64",
        "aarch64" => "aarch64",
        other => other,
    }
}

fn target_exe_name() -> &'static str {
    if cfg!(windows) {
        "paperforge-trans.exe"
    } else {
        "paperforge-trans"
    }
}

fn ocr_exe_name() -> &'static str {
    if cfg!(windows) {
        "paperforge-ocr.exe"
    } else {
        "paperforge-ocr"
    }
}

fn pdfium_target_name() -> &'static str {
    if cfg!(windows) {
        "pdfium.dll"
    } else if cfg!(target_os = "macos") {
        "libpdfium.dylib"
    } else {
        "libpdfium.so"
    }
}

fn pdfium_search_names() -> &'static [&'static str] {
    if cfg!(windows) {
        &["pdfium.dll"]
    } else if cfg!(target_os = "macos") {
        &["libpdfium.dylib", "pdfium.dylib"]
    } else {
        &["libpdfium.so", "pdfium.so"]
    }
}

fn copy_dir_all(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|e| format!("{}: {e}", to.display()))?;
    for entry in fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let source = entry.path();
        let target = to.join(entry.file_name());
        if source.is_dir() {
            copy_dir_all(&source, &target)?;
        } else {
            fs::copy(&source, &target)
                .map_err(|e| format!("{} -> {}: {e}", source.display(), target.display()))?;
        }
    }
    Ok(())
}

fn copy_file(from: &Path, to: &Path) -> Result<(), String> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    fs::copy(from, to).map_err(|e| format!("{} -> {}: {e}", from.display(), to.display()))?;
    Ok(())
}

fn ensure_fonts(root: &Path, fonts: &Path, python: &str) -> Result<(), String> {
    let required = ["NotoSerifSC-VF.ttf", "NotoSansSC-VF.ttf", "DejaVuSans.ttf"];
    if required.iter().all(|name| fonts.join(name).is_file()) {
        return Ok(());
    }
    let mut command = Command::new(python);
    command
        .arg(root.join("scripts").join("fetch_fonts.py"))
        .arg("--outdir")
        .arg(fonts)
        .current_dir(root);
    run(command).map_err(|e| format!("font fetch failed: {e}"))?;
    if let Some(missing) = required.iter().find(|name| !fonts.join(name).is_file()) {
        return Err(format!("font still missing after fetch: {missing}"));
    }
    Ok(())
}

fn locate_rust_cli(root: &Path, opts: &Options) -> Result<PathBuf, String> {
    let exe = opts
        .binary
        .clone()
        .unwrap_or_else(|| root.join("target").join("release").join(target_exe_name()));
    if !exe.is_file() {
        return Err(format!(
            "Rust CLI not found: {}. Build it first with `cargo build --release --locked --manifest-path {}` or pass --binary PATH.",
            exe.display(),
            root.join("Cargo.toml").display()
        ));
    }
    Ok(exe)
}

fn build_ocr_sidecar(root: &Path, opts: &Options) -> Result<PathBuf, String> {
    let dist = opts.outdir.join("ocr-pyinstaller-dist");
    let work = opts.outdir.join("ocr-pyinstaller-work");
    if dist.exists() {
        fs::remove_dir_all(&dist).map_err(|e| format!("{}: {e}", dist.display()))?;
    }
    let mut command = Command::new(&opts.python);
    command
        .args(["-m", "PyInstaller", "--noconfirm", "--clean", "--distpath"])
        .arg(&dist)
        .arg("--workpath")
        .arg(&work)
        .arg(root.join("packaging").join("paperforge_ocr_cli.spec"))
        .current_dir(root);
    let mut paths = vec![opts.ocr_src.join("src")];
    if let Some(existing) = env::var_os("PYTHONPATH") {
        paths.extend(env::split_paths(&existing));
    }
    command.env("PAPERFORGE_OCR_SRC", opts.ocr_src.join("src"));
    command.env(
        "PYTHONPATH",
        env::join_paths(paths).map_err(|e| e.to_string())?,
    );
    run(command)?;
    let folder = dist.join("paperforge-ocr");
    let exe = folder.join(ocr_exe_name());
    if !exe.is_file() {
        return Err(format!(
            "PyInstaller OCR sidecar output missing: {}",
            exe.display()
        ));
    }
    Ok(folder)
}

fn find_named_file(dir: &Path, names: &[&str], depth: usize) -> Option<PathBuf> {
    if depth == 0 || !dir.is_dir() {
        return None;
    }
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path.is_file() {
            if let Some(name) = path.file_name().and_then(|v| v.to_str()) {
                if names
                    .iter()
                    .any(|candidate| name.eq_ignore_ascii_case(candidate))
                {
                    return Some(path);
                }
            }
        } else if let Some(found) = find_named_file(&path, names, depth - 1) {
            return Some(found);
        }
    }
    None
}

fn locate_pdfium_with_python(opts: &Options) -> Option<PathBuf> {
    let names = pdfium_search_names()
        .iter()
        .map(|name| format!("{name:?}"))
        .collect::<Vec<_>>()
        .join(",");
    let script = format!(
        "import pathlib,pypdfium2_raw\np=pathlib.Path(pypdfium2_raw.__file__).parent\nnames={{{names}}}\nfor f in p.rglob('*'):\n    if f.is_file() and f.name.lower() in names:\n        print(f)\n        break"
    );
    let output = Command::new(&opts.python)
        .args(["-c", &script])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let path = PathBuf::from(text);
    path.is_file().then_some(path)
}

fn copy_pdfium(ocr_dir: &Path, work: &Path, opts: &Options) -> Result<PathBuf, String> {
    let source = find_named_file(ocr_dir, pdfium_search_names(), 6)
        .or_else(|| locate_pdfium_with_python(opts))
        .ok_or_else(|| {
            "Pdfium runtime not found in OCR sidecar or Python pypdfium2 installation".to_string()
        })?;
    let target = work.join(pdfium_target_name());
    copy_file(&source, &target)?;
    Ok(target)
}

fn make_smoke_fixture(root: &Path, outdir: &Path, opts: &Options) -> Result<PathBuf, String> {
    let fixture = outdir.join("smoke-fixture");
    if fixture.exists() {
        fs::remove_dir_all(&fixture).map_err(|e| format!("{}: {e}", fixture.display()))?;
    }
    let mut command = Command::new(&opts.python);
    command
        .arg(root.join("packaging").join("make_smoke_fixture.py"))
        .arg(&fixture)
        .current_dir(root);
    run(command)?;
    Ok(fixture)
}

fn base_smoke_command(cli: &Path, work: &Path, config: &Path) -> Command {
    let mut command = Command::new(cli);
    command
        .current_dir(work)
        .env_remove("PAPERFORGE_OCR_BIN")
        .env_remove("PAPERFORGE_TRANS_PYTHON")
        .env_remove("PAPERFORGE_TRANS_CONFIG")
        .env_remove("PAPERFORGE_TRANS_API_KEY")
        .env_remove("PAPERFORGE_TRANS_BASE_URL")
        .env_remove("PAPERFORGE_TRANS_MODEL")
        .env_remove("PAPERFORGE_TRANS_FONT")
        .env_remove("PAPERFORGE_TRANS_FONT_DIR")
        .env_remove("PAPERFORGE_TRANS_PDFIUM")
        .env("PAPERFORGE_TRANS_NO_PROMPT", "1")
        .env("PAPERFORGE_TRANS_CONFIG", config);
    command
}

fn run_smoke(
    root: &Path,
    cli: &Path,
    work: &Path,
    outdir: &Path,
    opts: &Options,
) -> Result<(), String> {
    let config = outdir.join("smoke-no-config.toml");
    let _ = fs::remove_file(&config);

    let mut version_command = base_smoke_command(cli, work, &config);
    version_command.arg("--version");
    let version_output = version_command
        .output()
        .map_err(|error| format!("packaged CLI --version failed: {error}"))?;
    if !version_output.status.success() {
        return Err(format!(
            "packaged CLI --version failed with {}: {}",
            version_output.status,
            String::from_utf8_lossy(&version_output.stderr)
        ));
    }

    let mut doctor_command = base_smoke_command(cli, work, &config);
    doctor_command
        .args(["doctor", "--json", "--config"])
        .arg(&config);
    let doctor_output = doctor_command
        .output()
        .map_err(|error| format!("packaged CLI doctor failed: {error}"))?;
    if !doctor_output.status.success() {
        return Err(format!(
            "packaged CLI doctor failed with {}: stdout={} stderr={}",
            doctor_output.status,
            String::from_utf8_lossy(&doctor_output.stdout),
            String::from_utf8_lossy(&doctor_output.stderr)
        ));
    }
    let doctor: serde_json::Value = serde_json::from_slice(&doctor_output.stdout)
        .map_err(|error| format!("packaged doctor returned invalid JSON: {error}"))?;
    if doctor.get("ok").and_then(serde_json::Value::as_bool) != Some(true) {
        return Err(format!("packaged doctor not ok: {doctor}"));
    }
    let checks = doctor.get("checks").cloned().unwrap_or_default();
    if checks
        .get("paperforge_ocr")
        .is_none_or(serde_json::Value::is_null)
    {
        return Err(format!(
            "packaged doctor did not find bundled OCR sidecar: {doctor}"
        ));
    }
    if checks
        .get("ocr_provider_status_error")
        .is_some_and(|v| !v.is_null())
    {
        return Err(format!(
            "packaged doctor reported ocr_provider_status_error: {doctor}"
        ));
    }
    if !checks
        .get("ocr_provider_status")
        .is_some_and(serde_json::Value::is_array)
    {
        return Err(format!(
            "packaged doctor checks.ocr_provider_status is not a JSON array: {doctor}"
        ));
    }
    if checks
        .get("preview_engine")
        .and_then(serde_json::Value::as_bool)
        != Some(true)
    {
        return Err(format!(
            "packaged doctor did not find bundled Pdfium: {doctor}"
        ));
    }

    let ocr_exe = work.join("ocr").join(ocr_exe_name());
    let ocr_doctor_output = Command::new(&ocr_exe)
        .current_dir(work)
        .args(["doctor", "--json"])
        .output()
        .map_err(|error| format!("bundled OCR sidecar doctor failed to start: {error}"))?;
    if !ocr_doctor_output.status.success() {
        return Err(format!(
            "bundled OCR sidecar doctor failed with {}: stdout={} stderr={}",
            ocr_doctor_output.status,
            String::from_utf8_lossy(&ocr_doctor_output.stdout),
            String::from_utf8_lossy(&ocr_doctor_output.stderr)
        ));
    }
    let ocr_doctor: serde_json::Value = serde_json::from_slice(&ocr_doctor_output.stdout)
        .map_err(|error| format!("bundled OCR sidecar doctor returned invalid JSON: {error}"))?;
    if ocr_doctor.get("status").and_then(serde_json::Value::as_str) != Some("ok") {
        return Err(format!(
            "bundled OCR sidecar doctor status != ok: {ocr_doctor}"
        ));
    }

    let fixture = make_smoke_fixture(root, outdir, opts)?;
    let smoke_out = outdir.join("smoke-out");
    if smoke_out.exists() {
        fs::remove_dir_all(&smoke_out).map_err(|e| format!("{}: {e}", smoke_out.display()))?;
    }
    let mut translate_command = base_smoke_command(cli, work, &config);
    translate_command
        .arg("translate")
        .arg(fixture.join("source.pdf"))
        .arg("--bundle")
        .arg(fixture.join("bundle"))
        .arg("--output")
        .arg(&smoke_out)
        .args(["--provider", "mock", "--preview-pages", "1", "--config"])
        .arg(&config);
    let translate_output = translate_command
        .output()
        .map_err(|error| format!("packaged CLI translate failed to start: {error}"))?;
    if !translate_output.status.success() {
        return Err(format!(
            "packaged CLI translate failed with {}: stdout={} stderr={}",
            translate_output.status,
            String::from_utf8_lossy(&translate_output.stdout),
            String::from_utf8_lossy(&translate_output.stderr)
        ));
    }
    let translation_path = smoke_out.join("translation.json");
    let translation: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(&translation_path)
            .map_err(|error| format!("{}: {error}", translation_path.display()))?,
    )
    .map_err(|error| format!("packaged translation.json invalid: {error}"))?;
    if translation
        .get("bundle_dir")
        .and_then(serde_json::Value::as_str)
        .is_none()
    {
        return Err("packaged translation.json missing bundle_dir".into());
    }
    for required in [
        "translated.pdf",
        "layout.json",
        "translation.json",
        "previews/page_001.png",
    ] {
        let path = smoke_out.join(required);
        if !path.is_file() {
            return Err(format!(
                "packaged translate smoke output missing: {}",
                path.display()
            ));
        }
    }
    let _ = fs::remove_dir_all(&fixture);
    let _ = fs::remove_dir_all(&smoke_out);
    let _ = fs::remove_file(&config);
    Ok(())
}

fn collect_files(dir: &Path, base: &Path, out: &mut Vec<(PathBuf, PathBuf)>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, base, out)?;
        } else {
            let relative = path
                .strip_prefix(base)
                .map_err(|e| e.to_string())?
                .to_path_buf();
            out.push((path, relative));
        }
    }
    Ok(())
}

fn zip_directory(work: &Path, archive: &Path) -> Result<(), String> {
    let base = work.parent().unwrap_or(work);
    let mut files = Vec::new();
    collect_files(work, base, &mut files)?;
    files.sort_by(|a, b| a.1.cmp(&b.1));
    let file = File::create(archive).map_err(|e| format!("{}: {e}", archive.display()))?;
    let mut writer = ZipWriter::new(file);
    for (path, relative) in files {
        let name = relative.to_string_lossy().replace('\\', "/");
        let mode = executable_mode(&path);
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .compression_level(Some(6))
            .unix_permissions(mode);
        writer
            .start_file(name, options)
            .map_err(|e| e.to_string())?;
        let mut source = File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        std::io::copy(&mut source, &mut writer).map_err(|e| e.to_string())?;
    }
    writer.finish().map_err(|e| e.to_string())?;
    Ok(())
}

fn executable_mode(path: &Path) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::metadata(path) {
            if meta.permissions().mode() & 0o111 != 0 {
                return 0o755;
            }
        }
        0o644
    }
    #[cfg(not(unix))]
    {
        let extension = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default();
        if matches!(
            extension.to_ascii_lowercase().as_str(),
            "exe" | "dll" | "so" | "dylib"
        ) {
            0o755
        } else {
            0o644
        }
    }
}

fn sha256(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    Ok(out)
}

fn main() -> ExitCode {
    match run_packager() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("packager error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run_packager() -> Result<(), String> {
    let opts = parse_args();
    let root = repo_root();
    let version = verify_versions(&root)?;
    let os = os_name();
    let arch = arch_name();
    if !opts.ocr_src.is_dir() {
        return Err(format!(
            "PaperForge-ocr source not found: {}",
            opts.ocr_src.display()
        ));
    }
    fs::create_dir_all(&opts.outdir).map_err(|e| e.to_string())?;
    ensure_fonts(&root, &opts.fonts_dir, &opts.python)?;

    let rust_exe = locate_rust_cli(&root, &opts)?;
    let ocr_dir = build_ocr_sidecar(&root, &opts)?;

    let work = opts
        .outdir
        .join(format!("PaperForge-trans-v{version}-{os}-{arch}"));
    if work.exists() {
        fs::remove_dir_all(&work).map_err(|e| e.to_string())?;
    }
    fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let cli = work.join(target_exe_name());
    copy_file(&rust_exe, &cli)?;
    copy_dir_all(&ocr_dir, &work.join("ocr"))?;
    copy_pdfium(&work.join("ocr"), &work, &opts)?;
    copy_dir_all(&opts.fonts_dir, &work.join("fonts"))?;
    copy_file(&root.join("README.md"), &work.join("README.md"))?;
    if root.join("INSTALLATION.md").is_file() {
        copy_file(&root.join("INSTALLATION.md"), &work.join("INSTALLATION.md"))?;
    }
    copy_file(&root.join("LICENSE"), &work.join("LICENSE"))?;
    copy_file(&opts.ocr_src.join("LICENSE"), &work.join("OCR-LICENSE"))?;
    copy_file(
        &root.join("packaging").join("THIRD_PARTY_NOTICES.md"),
        &work.join("THIRD_PARTY_NOTICES.md"),
    )?;
    run_smoke(&root, &cli, &work, &opts.outdir, &opts)?;

    let archive = opts
        .outdir
        .join(format!("PaperForge-trans-v{version}-{os}-{arch}.zip"));
    zip_directory(&work, &archive)?;
    let size = fs::metadata(&archive).map_err(|e| e.to_string())?.len();
    let digest = sha256(&archive)?;
    println!("Archive: {}", archive.display());
    println!("Size: {size} bytes");
    println!("SHA-256: {digest}");
    Ok(())
}
