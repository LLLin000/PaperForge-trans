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
    skip_cargo: bool,
    skip_cli_build: bool,
    gui_bin: Option<PathBuf>,
    python: String,
}

fn usage() -> ! {
    eprintln!(
        "Usage: paperforge-trans-packager [--outdir DIR] [--ocr-src DIR] [--fonts-dir DIR]\n\
         \x20 [--skip-cargo] [--skip-cli-build] [--gui-bin FILE] [--python EXE]"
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
        skip_cargo: false,
        skip_cli_build: false,
        gui_bin: None,
        python: env::var("PAPERFORGE_TRANS_PYTHON").unwrap_or_else(|_| {
            if cfg!(windows) {
                "python".into()
            } else {
                "python3".into()
            }
        }),
    };
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |name: &str| args.next().unwrap_or_else(|| usage_named(name));
        match arg.as_str() {
            "--outdir" => opts.outdir = PathBuf::from(value("--outdir")),
            "--ocr-src" => opts.ocr_src = PathBuf::from(value("--ocr-src")),
            "--fonts-dir" => opts.fonts_dir = PathBuf::from(value("--fonts-dir")),
            "--gui-bin" => opts.gui_bin = Some(PathBuf::from(value("--gui-bin"))),
            "--python" => opts.python = value("--python"),
            "--skip-cargo" => opts.skip_cargo = true,
            "--skip-cli-build" => opts.skip_cli_build = true,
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
        env::current_dir().unwrap_or_else(|_| PathBuf::from(".")).join(path)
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
    let status = command.status().map_err(|error| format!("{label}: {error}"))?;
    if !status.success() {
        return Err(format!("{label} failed with {status}"));
    }
    Ok(())
}

fn project_version(root: &Path) -> Result<String, String> {
    let text = fs::read_to_string(root.join("pyproject.toml")).map_err(|e| e.to_string())?;
    let mut in_project = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_project = trimmed == "[project]";
            continue;
        }
        if in_project && trimmed.starts_with("version") {
            if let Some(value) = trimmed.split('"').nth(1) {
                return Ok(value.to_string());
            }
        }
    }
    Err("could not read [project].version from pyproject.toml".into())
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

fn copy_dir_all(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|e| format!("{}: {e}", to.display()))?;
    for entry in fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let source = entry.path();
        let target = to.join(entry.file_name());
        if source.is_dir() {
            copy_dir_all(&source, &target)?;
        } else {
            fs::copy(&source, &target).map_err(|e| format!("{}: {e}", target.display()))?;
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

fn build_gui(root: &Path) -> Result<PathBuf, String> {
    let mut command = Command::new("cargo");
    command
        .args(["build", "--release", "--locked"])
        .current_dir(root.join("gui"));
    run(command)?;
    let exe = if cfg!(windows) { "paperforge-trans.exe" } else { "paperforge-trans" };
    Ok(root.join("gui").join("target").join("release").join(exe))
}

fn build_cli(root: &Path, opts: &Options) -> Result<PathBuf, String> {
    let dist = opts.outdir.join("pyinstaller-dist");
    let work = opts.outdir.join("pyinstaller-work");
    let mut command = Command::new(&opts.python);
    command
        .args(["-m", "PyInstaller", "--noconfirm", "--clean", "--distpath"])
        .arg(&dist)
        .arg("--workpath")
        .arg(&work)
        .arg(root.join("packaging").join("paperforge_trans_cli.spec"))
        .current_dir(root);
    let mut paths = vec![root.join("src"), opts.ocr_src.join("src")];
    if let Some(existing) = env::var_os("PYTHONPATH") {
        paths.extend(env::split_paths(&existing));
    }
    command.env("PAPERFORGE_TRANS_SRC", root.join("src"));
    command.env("PAPERFORGE_OCR_SRC", opts.ocr_src.join("src"));
    command.env("PYTHONPATH", env::join_paths(paths).map_err(|e| e.to_string())?);
    run(command)?;
    let folder = dist.join("paperforge-trans-cli");
    let exe = if cfg!(windows) {
        folder.join("paperforge-trans-cli.exe")
    } else {
        folder.join("paperforge-trans-cli")
    };
    if !exe.is_file() {
        return Err(format!("PyInstaller output missing: {}", exe.display()));
    }
    Ok(folder)
}

fn collect_files(dir: &Path, base: &Path, out: &mut Vec<(PathBuf, PathBuf)>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, base, out)?;
        } else {
            let relative = path.strip_prefix(base).map_err(|e| e.to_string())?.to_path_buf();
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
        writer.start_file(name, options).map_err(|e| e.to_string())?;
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
        let extension = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
        if matches!(extension.to_ascii_lowercase().as_str(), "exe" | "dll" | "so" | "dylib") {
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

fn smoke(cli: &Path, fonts: &Path) -> Result<(), String> {
    for args in [vec!["--version"], vec!["doctor", "--json"]] {
        let mut command = Command::new(cli);
        command.args(&args).env("PAPERFORGE_TRANS_FONT_DIR", fonts);
        run(command)?;
    }
    Ok(())
}

fn stage_macos(
    root: &Path,
    work: &Path,
    opts: &Options,
    gui: &Path,
    cli_dir: &Path,
    version: &str,
) -> Result<(PathBuf, PathBuf), String> {
    let app = work.join("PaperForge-trans.app");
    let macos = app.join("Contents").join("MacOS");
    let resources = app.join("Contents").join("Resources");
    copy_file(gui, &macos.join("paperforge-trans"))?;
    copy_dir_all(cli_dir, &macos.join("paperforge-trans-cli"))?;
    copy_dir_all(&opts.fonts_dir, &resources.join("fonts"))?;
    copy_file(&root.join("README.md"), &resources.join("README.md"))?;
    copy_file(&root.join("LICENSE"), &resources.join("LICENSE"))?;
    copy_file(&opts.ocr_src.join("LICENSE"), &resources.join("OCR-LICENSE"))?;
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.paperforge.trans</string>
<key>CFBundleName</key><string>PaperForge-trans</string>
<key>CFBundleShortVersionString</key><string>{version}</string>
<key>CFBundleVersion</key><string>{version}</string>
<key>CFBundleExecutable</key><string>paperforge-trans</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>NSHighResolutionCapable</key><true/>
<key>LSMinimumSystemVersion</key><string>11.0</string>
</dict></plist>
"#
    );
    fs::write(app.join("Contents").join("Info.plist"), plist).map_err(|e| e.to_string())?;
    let mut sign = Command::new("codesign");
    sign.args(["--force", "--deep", "--sign", "-"]).arg(&app);
    run(sign)?;
    let cli = macos
        .join("paperforge-trans-cli")
        .join("paperforge-trans-cli");
    Ok((cli, resources.join("fonts")))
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
    let version = project_version(&root)?;
    let os = os_name();
    let arch = arch_name();
    if !opts.ocr_src.is_dir() {
        return Err(format!("PaperForge-ocr source not found: {}", opts.ocr_src.display()));
    }
    fs::create_dir_all(&opts.outdir).map_err(|e| e.to_string())?;
    ensure_fonts(&root, &opts.fonts_dir, &opts.python)?;

    let gui = match &opts.gui_bin {
        Some(path) => absolute(path.clone()),
        None if opts.skip_cargo => {
            let exe = if cfg!(windows) { "paperforge-trans.exe" } else { "paperforge-trans" };
            root.join("gui").join("target").join("release").join(exe)
        }
        None => build_gui(&root)?,
    };
    if !gui.is_file() {
        return Err(format!("GUI binary not found: {}", gui.display()));
    }

    let cli_dir = if opts.skip_cli_build {
        opts.outdir.join("pyinstaller-dist").join("paperforge-trans-cli")
    } else {
        build_cli(&root, &opts)?
    };
    if !cli_dir.is_dir() {
        return Err(format!("frozen CLI directory not found: {}", cli_dir.display()));
    }

    let work = opts.outdir.join(format!("PaperForge-trans-v{version}-{os}-{arch}"));
    if work.exists() {
        fs::remove_dir_all(&work).map_err(|e| e.to_string())?;
    }
    fs::create_dir_all(&work).map_err(|e| e.to_string())?;

    let (cli, smoke_fonts) = if cfg!(target_os = "macos") {
        stage_macos(&root, &work, &opts, &gui, &cli_dir, &version)?
    } else {
        let gui_name = if cfg!(windows) { "paperforge-trans.exe" } else { "paperforge-trans" };
        copy_file(&gui, &work.join(gui_name))?;
        copy_dir_all(&cli_dir, &work.join("paperforge-trans-cli"))?;
        copy_dir_all(&opts.fonts_dir, &work.join("fonts"))?;
        copy_file(&root.join("README.md"), &work.join("README.md"))?;
        copy_file(&root.join("LICENSE"), &work.join("LICENSE"))?;
        copy_file(&opts.ocr_src.join("LICENSE"), &work.join("OCR-LICENSE"))?;
        let cli_name = if cfg!(windows) { "paperforge-trans-cli.exe" } else { "paperforge-trans-cli" };
        let cli = work.join("paperforge-trans-cli").join(cli_name);
        (cli, work.join("fonts"))
    };

    let archive = opts
        .outdir
        .join(format!("PaperForge-trans-v{version}-{os}-{arch}.zip"));
    zip_directory(&work, &archive)?;
    smoke(&cli, &smoke_fonts)?;
    let size = fs::metadata(&archive).map_err(|e| e.to_string())?.len();
    let digest = sha256(&archive)?;
    println!("Archive: {}", archive.display());
    println!("Size: {size} bytes");
    println!("SHA-256: {digest}");
    Ok(())
}
