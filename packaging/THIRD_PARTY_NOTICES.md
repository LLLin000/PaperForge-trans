# Third-Party Notices

This release archive of **PaperForge-trans** (Apache-2.0, see `LICENSE`) bundles the following third-party software, runtimes, and assets. For the full license of **PaperForge-ocr**, see `OCR-LICENSE`.

## Pdfium (`pdfium.dll` / `libpdfium.so` / `libpdfium.dylib`)

- Project: Google PDFium / Chromium PDFium (distributed via `pypdfium2_raw`)
- License: Apache-2.0 and BSD-3-Clause (plus embedded Chromium third-party component notices)
- Source: https://pdfium.googlesource.com/pdfium/
- Notice: Redistributed binary includes components covered by Apache-2.0, BSD-3-Clause, and related Chromium open-source licenses. See upstream `LICENSE` and `third_party/` notices in the PDFium repository.

## PyInstaller Runtime (`ocr/_internal/`)

- Project: PyInstaller bootloader and frozen runtime
- License: GNU GPL v2 (or later) with the **PyInstaller Bootloader Exception**, which permits distribution of frozen applications without imposing GPL requirements on the bundled application code
- Source: https://github.com/pyinstaller/pyinstaller

## Bundled Python Dependencies (`ocr/_internal/`)

- **onnxruntime** — MIT License (https://github.com/microsoft/onnxruntime)
- **numpy** — BSD-3-Clause License (https://github.com/numpy/numpy)
- **Pillow (`PIL`)** — MIT-CMU License (https://github.com/python-pillow/Pillow)
- **pypdfium2** — Apache-2.0 OR BSD-3-Clause License (https://github.com/pypdfium2-team/pypdfium2)
- **requests** — Apache-2.0 License (https://github.com/psf/requests)

## Bundled Fonts (`fonts/`)

- **Noto Serif SC / Noto Sans SC** (`NotoSerifSC-VF.ttf`, `NotoSansSC-VF.ttf`) — SIL Open Font License 1.1 (OFL-1.1) (https://github.com/notofonts/noto-cjk)
- **DejaVu Sans** (`DejaVuSans.ttf`) — Bitstream Vera / Arev / Public Domain Font License (https://dejavu-fonts.github.io/)

Refer to any individual license files bundled alongside the fonts inside `fonts/` and inside `ocr/_internal/` for complete upstream license texts.
