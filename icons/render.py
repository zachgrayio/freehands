"""Run with `uv run --with pillow icons/render.py` to refresh desktop assets."""
import os
import subprocess
import sys
import tempfile
from pathlib import Path

from PIL import Image

out = Path(__file__).resolve().parent
with tempfile.TemporaryDirectory() as tmp:
    capture = Path(tmp) / 'banner.ppm'
    subprocess.run(
        ['cargo', 'test', '--locked', '--manifest-path', 'gui/Cargo.toml',
         'capture_banner', '--', '--ignored', '--nocapture'],
        cwd=out.parent, check=True,
        env=dict(os.environ, FREEHANDS_CAPTURE=str(capture),
                 PYTHON3=os.getenv('PYTHON3', sys.executable)),
    )
    with Image.open(capture) as banner:
        side = banner.width + 72
        offset = ((side - banner.width) // 2, (side - banner.height) // 2)
        square = Image.new('RGB', (side, side))
        square.paste(banner, offset)
        mask = Image.new('L', square.size)
        mask.paste(Image.frombytes('L', banner.size, capture.with_suffix('.alpha').read_bytes()), offset)


def thumbnail(image, size):
    # Average light, not encoded RGB, so subpixel dots don't fade to black.
    linear = [(i / 255) ** 2.2 * 65535 for i in range(256)]
    encoded = [round(255 * (i / 65535) ** (1 / 2.2)) for i in range(65536)]
    channels = []
    for channel in image.split():
        light = channel.point(linear, 'I').resize((size, size), Image.Resampling.LANCZOS)
        channels.append(light.point(encoded, 'L'))
    return channels[0] if image.mode == 'L' else Image.merge('RGB', channels)


def render(size):
    if size > 128:
        return square.resize((size, size), Image.Resampling.LANCZOS)
    return thumbnail(square, size)


logo = render(1024)
logo.save(out / 'freehands.png')
# The capture is premultiplied on black. Resize coverage with the same
# light-space filter, then unpremultiply so other themes get clean edges.
alpha = thumbnail(mask, 120)
sidebar = Image.merge('RGBa', (*render(120).split(), alpha)).convert('RGBA')
sidebar.crop((0, 30, 120, 90)).save(out / 'sidebar.png')
sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256, 512]
variants = [render(n) for n in sizes]
logo.save(out / 'freehands.ico', sizes=[(n, n) for n in sizes if n <= 256],
          append_images=variants)
logo.save(out / 'freehands.icns', append_images=variants)
