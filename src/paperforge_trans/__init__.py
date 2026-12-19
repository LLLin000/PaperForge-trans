"""PaperForge-trans: layout-preserving academic PDF translation on PaperForge-ocr."""

from .bundle import load_bundle
from .layout import build_layout
from .pipeline import TransformRequest, TransformResult, transform
from .translate import MockProvider, OpenAICompatProvider, TranslationError, TranslationProvider
from .typeset import fit_typeset, resolve_font_path
from .units import build_units

__version__ = "0.1.3"

__all__ = [
    "MockProvider",
    "OpenAICompatProvider",
    "TransformRequest",
    "TransformResult",
    "TranslationError",
    "TranslationProvider",
    "__version__",
    "build_layout",
    "build_units",
    "fit_typeset",
    "load_bundle",
    "resolve_font_path",
    "transform",
]
