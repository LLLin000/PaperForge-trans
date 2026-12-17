import os
from pathlib import Path

from PyInstaller.utils.hooks import collect_data_files, collect_submodules


datas = collect_data_files(
    "paperforge_ocr",
    includes=["engine_manifest.json", "arbiter/models/*.json", "arbiter/models/*.onnx", "arbiter/models/*.npz"],
)
hiddenimports = []
for package in ("paperforge_ocr", "paperforge_trans"):
    hiddenimports += collect_submodules(package)

pathex = [str(Path(SPECPATH))]
for key in ("PAPERFORGE_TRANS_SRC", "PAPERFORGE_OCR_SRC"):
    value = os.environ.get(key)
    if value:
        pathex.append(value)

# Keep the frozen CLI lean: optional ML/training stacks (and AGPL PyMuPDF) must
# never be pulled in just because they exist in the build machine's environment.
excludes = [
    "torch", "torchvision", "torchaudio", "transformers", "sklearn", "scipy",
    "pandas", "matplotlib", "seaborn", "IPython", "jupyter", "notebook",
    "tensorflow", "keras", "cv2", "sympy", "nltk", "pydub", "yt_dlp",
    "pytest", "mypy", "ruff", "fitz", "pymupdf", "pymupdf4llm",
    "PyQt5", "PyQt6", "PySide2", "PySide6", "tkinter",
    "lightgbm", "xgboost", "catboost", "fastapi", "uvicorn", "grpc",
    "boto3", "botocore", "google.cloud", "opentelemetry", "cryptography",
    "Crypto", "soundfile", "keyring", "dns", "anyio", "orjson",
]

a = Analysis(
    ["cli_entry.py"],
    pathex=pathex,
    binaries=[],
    datas=datas,
    hiddenimports=hiddenimports + ["requests", "reportlab", "pypdf", "pypdfium2"],
    hookspath=[],
    hooksconfig={},
    runtime_hooks=[],
    excludes=excludes,
    noarchive=False,
    optimize=0,
)
pyz = PYZ(a.pure)
exe = EXE(pyz, a.scripts, [], exclude_binaries=True, name="paperforge-trans-cli", console=True, strip=False, upx=False)
coll = COLLECT(exe, a.binaries, a.datas, strip=False, upx=False, name="paperforge-trans-cli")
