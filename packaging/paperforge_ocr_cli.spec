import os
from pathlib import Path

from PyInstaller.utils.hooks import collect_data_files, collect_submodules

datas = collect_data_files(
    "paperforge_ocr",
    includes=[
        "engine_manifest.json",
        "arbiter/models/*.json",
        "arbiter/models/*.onnx",
        "arbiter/models/*.npz",
    ],
)
hiddenimports = collect_submodules("paperforge_ocr") + [
    "requests",
    "pypdfium2",
    "pypdfium2_raw",
    "onnxruntime",
    "numpy",
    "PIL",
]

pathex = [str(Path(SPECPATH))]
value = os.environ.get("PAPERFORGE_OCR_SRC")
if value:
    pathex.append(value)

# Keep the OCR sidecar lean. Optional ML stacks and PyMuPDF are not required
# for the shipped cloud/local-MinerU/PaddleOCR providers.
excludes = [
    "torch", "torchvision", "torchaudio", "transformers", "sklearn", "scipy",
    "pandas", "matplotlib", "seaborn", "IPython", "jupyter", "notebook",
    "tensorflow", "keras", "cv2", "sympy", "nltk", "pydub", "yt_dlp",
    "pytest", "mypy", "ruff", "fitz", "pymupdf", "pymupdf4llm",
    "PyQt5", "PyQt6", "PySide2", "PySide6", "tkinter",
    "lightgbm", "xgboost", "catboost", "fastapi", "uvicorn", "grpc",
    "boto3", "botocore", "google.cloud", "opentelemetry", "keyring",
    "soundfile", "anyio", "orjson",
]

a = Analysis(
    ["ocr_cli_entry.py"],
    pathex=pathex,
    binaries=[],
    datas=datas,
    hiddenimports=hiddenimports,
    hookspath=[],
    hooksconfig={},
    runtime_hooks=[],
    excludes=excludes,
    noarchive=False,
    optimize=0,
)
pyz = PYZ(a.pure)
exe = EXE(
    pyz,
    a.scripts,
    [],
    exclude_binaries=True,
    name="paperforge-ocr",
    console=True,
    strip=False,
    upx=False,
)
coll = COLLECT(
    exe,
    a.binaries,
    a.datas,
    strip=False,
    upx=False,
    name="paperforge-ocr",
)
