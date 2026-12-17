from __future__ import annotations

import argparse
import hashlib
import time
import urllib.request
from pathlib import Path

# SHA-256 values are filled from the pinned upstream artifacts; changing a URL
# requires reviewing and updating its digest.
FONTS = {
    "NotoSerifSC-VF.ttf": ("https://raw.githubusercontent.com/google/fonts/main/ofl/notoserifsc/NotoSerifSC%5Bwght%5D.ttf", "050080d9255a86808f2945bffac582b31ef32bc36411ce29563b4961670c66f9"),
    "NotoSansSC-VF.ttf": ("https://raw.githubusercontent.com/google/fonts/main/ofl/notosanssc/NotoSansSC%5Bwght%5D.ttf", "a3041811a78c361b1de50f953c805e0244951c21c5bd412f7232ef0d899af0da"),
    "DejaVuSans.ttf": ("https://raw.githubusercontent.com/matplotlib/matplotlib/v3.10.0/lib/matplotlib/mpl-data/fonts/ttf/DejaVuSans.ttf", "3fdf69cabf06049ea70a00b5919340e2ce1e6d02b0cc3c4b44fb6801bd1e0d22"),
}
LICENSES = {
    "OFL-NotoSerifSC.txt": "https://raw.githubusercontent.com/google/fonts/main/ofl/notoserifsc/OFL.txt",
    "OFL-NotoSansSC.txt": "https://raw.githubusercontent.com/google/fonts/main/ofl/notosanssc/OFL.txt",
    "DejaVu-LICENSE.txt": "https://raw.githubusercontent.com/dejavu-fonts/dejavu-fonts/version_2_37/LICENSE",
}


def fetch(url: str, dest: Path) -> bytes:
    error = None
    for attempt in range(3):
        try:
            with urllib.request.urlopen(url, timeout=60) as response:
                data = response.read()
            dest.write_bytes(data)
            return data
        except Exception as exc:
            error = exc
            if attempt < 2:
                time.sleep(attempt + 1)
    raise RuntimeError(f"Could not download {url}: {error}")


def main() -> int:
    parser = argparse.ArgumentParser(description="Fetch bundled PaperForge-trans fonts")
    parser.add_argument("--outdir", type=Path, default=Path("build/fonts"))
    args = parser.parse_args()
    args.outdir.mkdir(parents=True, exist_ok=True)
    sums = []
    for name, (url, expected) in FONTS.items():
        path = args.outdir / name
        data = fetch(url, path)
        digest = hashlib.sha256(data).hexdigest()
        if expected and digest != expected:
            path.unlink(missing_ok=True)
            raise RuntimeError(f"SHA-256 mismatch for {name}: got {digest}, expected {expected}")
        if not expected:
            raise RuntimeError(f"Pin SHA-256 for {name}: {digest}")
        sums.append(f"{digest}  {name}")
    for name, url in LICENSES.items():
        fetch(url, args.outdir / name)
    (args.outdir / "FONTS_SHA256SUMS.txt").write_text("\n".join(sums) + "\n", encoding="utf-8")
    print(f"Fonts and licenses written to {args.outdir}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
