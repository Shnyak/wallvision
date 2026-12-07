#!/usr/bin/env python3
"""Small, optional SPI-display startup screen for WallVision."""
import os
import subprocess

import numpy as np
from PIL import Image, ImageDraw, ImageFont

FRAMEBUFFER = os.environ.get("WALLVISION_MONITOR_FRAMEBUFFER", "/dev/fb1")
WIDTH = int(os.environ.get("WALLVISION_MONITOR_WIDTH", "480"))
HEIGHT = int(os.environ.get("WALLVISION_MONITOR_HEIGHT", "320"))
BG = (20, 27, 38)
PANEL = (31, 42, 57)
ACCENT = (50, 155, 220)
WHITE = (235, 241, 247)
MUTED = (150, 165, 180)


def network_address():
    try:
        output = subprocess.check_output(
            ["ip", "-4", "-o", "addr", "show", "scope", "global"],
            text=True,
            timeout=1,
        )
        for line in output.splitlines():
            fields = line.split()
            if "inet" in fields:
                index = fields.index("inet")
                if index + 1 < len(fields):
                    return fields[index + 1].split("/", 1)[0]
    except (OSError, subprocess.SubprocessError):
        pass
    return "адрес сети определяется"


def main():
    if not os.path.exists(FRAMEBUFFER):
        return 0

    image = Image.new("RGB", (WIDTH, HEIGHT), BG)
    draw = ImageDraw.Draw(image)
    font_path = "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"
    try:
        title = ImageFont.truetype(font_path, 34)
        body = ImageFont.truetype(font_path, 19)
        small = ImageFont.truetype(font_path, 14)
    except OSError:
        title = body = small = ImageFont.load_default()

    draw.rounded_rectangle(
        (18, 24, WIDTH - 18, HEIGHT - 24), radius=18, fill=PANEL
    )
    draw.text((42, 54), "WALLVISION", font=title, fill=WHITE)
    draw.rounded_rectangle((42, 111, 130, 117), radius=3, fill=ACCENT)
    draw.text((42, 145), "Видеостена запускается", font=body, fill=ACCENT)
    draw.text((42, 194), "Web Manager", font=small, fill=MUTED)
    draw.text((42, 218), f"http://{network_address()}:8080/manager", font=body, fill=WHITE)
    draw.text((42, HEIGHT - 58), "Локальный дисплей Raspberry Pi", font=small, fill=MUTED)

    rgb = np.asarray(image, dtype=np.uint8)
    red = rgb[:, :, 0].astype(np.uint16)
    green = rgb[:, :, 1].astype(np.uint16)
    blue = rgb[:, :, 2].astype(np.uint16)
    pixels = ((red >> 3) << 11) | ((green >> 2) << 5) | (blue >> 3)

    try:
        with open(FRAMEBUFFER, "wb") as framebuffer:
            framebuffer.write(pixels.astype("<u2", copy=False).tobytes())
    except OSError:
        # The optional SPI display must never prevent the HDMI camera wall
        # from starting when the framebuffer is absent or not writable.
        return 0
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
