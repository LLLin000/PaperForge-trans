from __future__ import annotations

import argparse
import hashlib
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def build(source: Path, out: Path) -> list[Path]:
    subprocess.run([sys.executable, "-m", "build", "--wheel", "--no-isolation", "--outdir", str(out)], cwd=source, check=True)
    return sorted(out.glob("*.whl"))


def main() -> int:
    parser = argparse.ArgumentParser(description="Build PaperForge-ocr and PaperForge-trans wheels")
    parser.add_argument("--ocr-src", type=Path, default=Path(os.environ.get("PAPERFORGE_OCR_SRC", ROOT.parent / "PaperForge-ocr")))
    parser.add_argument("--outdir", type=Path, default=ROOT / "dist" / "wheels")
    parser.add_argument("--trans-only", action="store_true", help="Build only paperforge-trans")
    args = parser.parse_args()
    out = args.outdir.resolve()
    out.mkdir(parents=True, exist_ok=True)
    if not args.trans_only:
        if not (args.ocr_src / "pyproject.toml").is_file():
            parser.error(f"OCR source not found: {args.ocr_src}")
        build(args.ocr_src.resolve(), out)
    build(ROOT, out)
    wheels = sorted(out.glob("*.whl"))
    (out / "SHA256SUMS.txt").write_text("".join(f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.name}\n" for p in wheels), encoding="utf-8")
    print(f"Built {len(wheels)} wheel(s) in {out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
