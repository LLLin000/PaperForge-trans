import json

from paperforge_trans.ocr import bundle_is_ready, source_fingerprint


def test_bundle_fingerprint_detects_replaced_source_pdf(tmp_path):
    pdf = tmp_path / "paper.pdf"
    pdf.write_bytes(b"%PDF- first")
    bundle = tmp_path / "bundle"
    (bundle / "derived").mkdir(parents=True)
    (bundle / "derived" / "resolved_document.json").touch()
    (bundle / "trans_source.json").write_text(json.dumps(source_fingerprint(pdf)))

    assert bundle_is_ready(bundle, pdf)
    pdf.write_bytes(b"%PDF- other")
    assert not bundle_is_ready(bundle, pdf)
    assert bundle_is_ready(bundle)
