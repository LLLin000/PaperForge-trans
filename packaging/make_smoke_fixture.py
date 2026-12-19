"""Create a tiny offline PDF + DocumentBundle for release smoke tests."""

from __future__ import annotations

import argparse
import json
from pathlib import Path


def _write_pdf(path: Path) -> None:
    lines = [
        "Left column original paragraph about medical image",
        "segmentation.",
        "Right column original paragraph about foundation",
        "models.",
    ]
    content = (
        "BT /F1 10 Tf 40 725 Td ("
        + lines[0]
        + ") Tj 0 -14 Td ("
        + lines[1]
        + ") Tj ET\n"
        + "BT /F1 10 Tf 310 725 Td ("
        + lines[2]
        + ") Tj 0 -14 Td ("
        + lines[3]
        + ") Tj ET\n"
    ).encode("ascii")
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] "
        b"/Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
        b"<< /Length " + str(len(content)).encode() + b" >>\nstream\n"
        + content
        + b"endstream",
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    ]
    out = bytearray(b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n")
    offsets = [0]
    for number, obj in enumerate(objects, start=1):
        offsets.append(len(out))
        out.extend(f"{number} 0 obj\n".encode())
        out.extend(obj)
        out.extend(b"\nendobj\n")
    xref = len(out)
    out.extend(f"xref\n0 {len(objects) + 1}\n".encode())
    out.extend(b"0000000000 65535 f \n")
    for offset in offsets[1:]:
        out.extend(f"{offset:010d} 00000 n \n".encode())
    out.extend(
        (
            f"trailer\n<< /Size {len(objects) + 1} /Root 1 0 R >>\n"
            f"startxref\n{xref}\n%%EOF\n"
        ).encode()
    )
    path.write_bytes(out)


def write_fixture(root: Path) -> None:
    root.mkdir(parents=True, exist_ok=True)
    pdf = root / "source.pdf"
    _write_pdf(pdf)

    left_rect = [40.0, 60.0, 290.0, 140.0]
    right_rect = [310.0, 60.0, 560.0, 140.0]
    left_text = "Left column original paragraph about medical image segmentation."
    right_text = "Right column original paragraph about foundation models."

    def span(text: str, rect: list[float]) -> dict:
        return {
            "text": text,
            "size": 10.0,
            "bbox": {
                "space": "pdf_user",
                "x0": rect[0],
                "y0": rect[1],
                "x1": rect[2],
                "y1": rect[3],
            },
        }

    bundle = root / "bundle"
    (bundle / "derived").mkdir(parents=True)
    (bundle / "evidence").mkdir(parents=True)
    resolved = {
        "doc_id": "smoke_doc",
        "blocks": [
            {
                "block_id": "p1_l",
                "page": 1,
                "role": "body_paragraph",
                "text": left_text,
                "bbox": {"space": "provider", "x0": 40, "y0": 60, "x1": 290, "y1": 140},
                "reading_order": 1,
                "zone": "body",
            },
            {
                "block_id": "p1_r",
                "page": 1,
                "role": "body_paragraph",
                "text": right_text,
                "bbox": {"space": "provider", "x0": 310, "y0": 60, "x1": 560, "y1": 140},
                "reading_order": 2,
                "zone": "body",
            },
        ],
        "figures": [],
        "tables": [],
    }
    (bundle / "derived" / "resolved_document.json").write_text(
        json.dumps(resolved), encoding="utf-8"
    )
    rows = [
        {
            "block_id": "p1_l",
            "page": 1,
            "role": "body_paragraph",
            "bbox": left_rect,
            "text": left_text,
            "page_width": 600.0,
            "page_height": 800.0,
            "span_metadata": [{"size": 10.0}],
        },
        {
            "block_id": "p1_r",
            "page": 1,
            "role": "body_paragraph",
            "bbox": right_rect,
            "text": right_text,
            "page_width": 600.0,
            "page_height": 800.0,
            "span_metadata": [{"size": 10.0}],
        },
    ]
    (bundle / "derived" / "blocks.structured.jsonl").write_text(
        "".join(json.dumps(row) + "\n" for row in rows), encoding="utf-8"
    )
    evidence = {
        "pages": [
            {
                "page": 1,
                "page_width_pt": 600.0,
                "page_height_pt": 800.0,
                "spans_by_block": {
                    "p1_l": [span(left_text, left_rect)],
                    "p1_r": [span(right_text, right_rect)],
                },
            }
        ]
    }
    (bundle / "evidence" / "document_evidence.json").write_text(
        json.dumps(evidence), encoding="utf-8"
    )
    (bundle / "bundle.manifest.json").write_text(
        json.dumps({"doc_id": "smoke_doc"}), encoding="utf-8"
    )


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("outdir", type=Path)
    args = parser.parse_args()
    write_fixture(args.outdir)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
