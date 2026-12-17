from __future__ import annotations

import argparse
import hashlib
import os
import platform
import shutil
import subprocess
import sys
import tomllib
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def run(*command: str, cwd: Path = ROOT, env: dict[str, str] | None = None) -> None:
    subprocess.run(command, cwd=cwd, env=env, check=True)


def main() -> int:
    parser = argparse.ArgumentParser(description="Build a standalone PaperForge-trans desktop release")
    parser.add_argument("--outdir", type=Path, default=ROOT / "dist-desktop")
    parser.add_argument("--ocr-src", type=Path, default=Path(os.environ.get("PAPERFORGE_OCR_SRC", ROOT.parent / "PaperForge-ocr")))
    parser.add_argument("--fonts-dir", type=Path, default=ROOT / "build" / "fonts")
    parser.add_argument("--skip-cargo", action="store_true")
    parser.add_argument("--gui-bin", type=Path)
    args = parser.parse_args()
    outdir = args.outdir.resolve()
    fonts = args.fonts_dir.resolve()
    ocr_src = args.ocr_src.resolve()
    with (ROOT / "pyproject.toml").open("rb") as stream:
        version = tomllib.load(stream)["project"]["version"]
    system = platform.system().lower()
    arch = {"AMD64": "x86_64", "x86_64": "x86_64", "aarch64": "aarch64", "arm64": "aarch64", "ARM64": "aarch64"}.get(platform.machine(), platform.machine().lower())
    os_name = {"windows": "windows", "darwin": "macos", "linux": "linux"}.get(system, system)
    if not all((fonts / name).is_file() for name in ("NotoSerifSC-VF.ttf", "NotoSansSC-VF.ttf", "DejaVuSans.ttf")):
        parser.error(f"Expected all three fonts in {fonts}; run scripts/fetch_fonts.py first")

    gui_bin = args.gui_bin.resolve() if args.gui_bin else ROOT / "gui" / "target" / "release" / ("paperforge-trans.exe" if system == "windows" else "paperforge-trans")
    if not args.skip_cargo and not args.gui_bin:
        run("cargo", "build", "--release", "--locked", cwd=ROOT / "gui")
    if not gui_bin.is_file():
        parser.error(f"GUI binary not found: {gui_bin}")

    work = outdir / f"PaperForge-trans-v{version}-{os_name}-{arch}"
    if work.exists():
        shutil.rmtree(work)
    work.mkdir(parents=True)
    cli_env = os.environ.copy()
    cli_env["PAPERFORGE_TRANS_SRC"] = str(ROOT / "src")
    cli_env["PAPERFORGE_OCR_SRC"] = str(ocr_src / "src")
    cli_env["PYTHONPATH"] = os.pathsep.join(str(p) for p in (ROOT / "src", ocr_src / "src", Path(cli_env.get("PYTHONPATH", "."))))
    run(sys.executable, "-m", "PyInstaller", "--noconfirm", "--clean", "--distpath", str(outdir / "pyinstaller-dist"), "--workpath", str(outdir / "pyinstaller-work"), str(ROOT / "packaging" / "paperforge_trans_cli.spec"), cwd=ROOT, env=cli_env)
    frozen_cli = outdir / "pyinstaller-dist" / "paperforge-trans-cli"
    if system == "windows":
        frozen_cli = frozen_cli / "paperforge-trans-cli.exe"
    if not frozen_cli.is_file():
        parser.error(f"PyInstaller output missing: {frozen_cli}")

    if system == "darwin":
        app = work / "PaperForge-trans.app"
        macos, resources = app / "Contents" / "MacOS", app / "Contents" / "Resources"
        macos.mkdir(parents=True)
        resources.mkdir(parents=True)
        shutil.copy2(gui_bin, macos / "paperforge-trans")
        shutil.copytree(frozen_cli.parent, macos / "paperforge-trans-cli")
        shutil.copytree(fonts, resources / "fonts")
        (app / "Contents" / "Info.plist").write_text("""<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>com.paperforge.trans</string><key>CFBundleName</key><string>PaperForge-trans</string><key>CFBundleExecutable</key><string>paperforge-trans</string><key>CFBundlePackageType</key><string>APPL</string><key>NSHighResolutionCapable</key><true/><key>LSMinimumSystemVersion</key><string>11.0</string></dict></plist>\n""", encoding="utf-8")
        shutil.copy2(ROOT / "README.md", resources / "README.md")
        shutil.copy2(ROOT / "LICENSE", resources / "LICENSE")
        shutil.copy2(ocr_src / "LICENSE", resources / "OCR-LICENSE")
        run("codesign", "--force", "--deep", "--sign", "-", str(app))
    else:
        shutil.copy2(gui_bin, work / ("paperforge-trans.exe" if system == "windows" else "paperforge-trans"))
        shutil.copytree(frozen_cli.parent, work / "paperforge-trans-cli")
        shutil.copytree(fonts, work / "fonts")
        shutil.copy2(ROOT / "README.md", work / "README.md")
        shutil.copy2(ROOT / "LICENSE", work / "LICENSE")
        shutil.copy2(ocr_src / "LICENSE", work / "OCR-LICENSE")

    outdir.mkdir(parents=True, exist_ok=True)
    archive = outdir / f"PaperForge-trans-v{version}-{os_name}-{arch}.zip"
    with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED, compresslevel=6) as zf:
        for path in sorted(work.rglob("*")):
            if path.is_file():
                zf.write(path, path.relative_to(outdir))
    cli = (work / "PaperForge-trans.app" / "Contents" / "MacOS" / "paperforge-trans-cli" / "paperforge-trans-cli") if system == "darwin" else work / "paperforge-trans-cli" / ("paperforge-trans-cli.exe" if system == "windows" else "paperforge-trans-cli")
    smoke_env = os.environ.copy()
    smoke_env["PAPERFORGE_TRANS_FONT_DIR"] = str((work / "PaperForge-trans.app" / "Contents" / "Resources" / "fonts") if system == "darwin" else work / "fonts")
    run(str(cli), "--version", env=smoke_env)
    run(str(cli), "doctor", "--json", env=smoke_env)
    print(f"Archive: {archive}\nSize: {archive.stat().st_size} bytes\nSHA-256: {hashlib.sha256(archive.read_bytes()).hexdigest()}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
