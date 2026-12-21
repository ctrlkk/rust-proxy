"""Regenerate with: uv run --with resvg-py --with pillow assets/icons.py"""
from io import BytesIO
from pathlib import Path

import resvg_py
from PIL import Image

root = Path(__file__).parent
svg = (root / "icon.svg").read_text(encoding="utf-8")
png = resvg_py.svg_to_bytes(svg_string=svg, width=1024, height=1024)
image = Image.open(BytesIO(png))
image.save(root / "icon.png")
image.resize((64, 64), Image.Resampling.LANCZOS).save(root / "icon-64.png")
image.save(root / "icon.ico", sizes=[(s, s) for s in (16, 20, 24, 32, 40, 48, 64, 128, 256)])
