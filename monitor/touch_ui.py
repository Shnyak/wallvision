#!/usr/bin/env python3
"""Optional SPI touchscreen controller for the WallVision service.

The touchscreen is a local client of the same authenticated REST API used by
Web Manager. It never maintains a second camera/panel configuration.
"""
import json
import os
import struct
import time
import urllib.error
import urllib.request

import numpy as np
from PIL import Image, ImageDraw, ImageFont

WIDTH = int(os.getenv("WALLVISION_MONITOR_WIDTH", "480"))
HEIGHT = int(os.getenv("WALLVISION_MONITOR_HEIGHT", "320"))
FB = os.getenv("WALLVISION_MONITOR_FRAMEBUFFER", "/dev/fb1")
TOUCH = os.getenv("WALLVISION_MONITOR_TOUCH", "/dev/input/event0")
API = os.getenv("WALLVISION_MONITOR_API", "http://127.0.0.1:8080")
TOKEN = os.getenv("WALLVISION_RESTART_TOKEN", "").strip()
X_MIN = int(os.getenv("WALLVISION_TOUCH_X_MIN", "191"))
X_MAX = int(os.getenv("WALLVISION_TOUCH_X_MAX", "3675"))
Y_MIN = int(os.getenv("WALLVISION_TOUCH_Y_MIN", "240"))
Y_MAX = int(os.getenv("WALLVISION_TOUCH_Y_MAX", "3833"))
NAV = 56
CONTENT = WIDTH - NAV
BG, PANEL, NAV_BG = (20, 27, 38), (31, 42, 57), (13, 19, 29)
ACCENT, WHITE, MUTED = (50, 155, 220), (235, 241, 247), (150, 165, 180)
PAGE = "home"
STATUS, PANELS, CAMERAS, DISPLAY, SETTINGS = {}, [], [], {}, {}
MESSAGE = ""
MESSAGE_AT = 0.0
SCROLL = 0
PRESSED = None
LAST_ACTIVITY = time.monotonic()
DISPLAY_ASLEEP = False

try:
    FONT = ImageFont.truetype("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", 15)
    SMALL = ImageFont.truetype("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", 11)
    TITLE = ImageFont.truetype("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", 20)
except OSError:
    FONT = SMALL = TITLE = ImageFont.load_default()


def api(path, method="GET", payload=None):
    if not TOKEN:
        raise RuntimeError("Не задан токен локального API")
    data = None if payload is None else json.dumps(payload).encode()
    request = urllib.request.Request(
        API + path, data=data, method=method,
        headers={"Authorization": "Bearer " + TOKEN,
                 "Content-Type": "application/json"},
    )
    with urllib.request.urlopen(request, timeout=3) as response:
        raw = response.read()
        return json.loads(raw) if raw else {}


def refresh():
    global STATUS, PANELS, CAMERAS, DISPLAY, SETTINGS, DISPLAY_ASLEEP
    STATUS = api("/api/status")
    panel_data = api("/api/panels")
    PANELS = panel_data.get("panels", [])
    CAMERAS = api("/api/cameras")
    DISPLAY = api("/api/monitor/display")
    DISPLAY_ASLEEP = DISPLAY.get("powered") is False
    SETTINGS = api("/api/settings")


def notify(message):
    global MESSAGE, MESSAGE_AT
    MESSAGE, MESSAGE_AT = str(message)[:62], time.monotonic()


def action(path, payload=None):
    try:
        api(path, "POST", payload)
        notify("Выполнено")
        refresh()
    except Exception as error:
        notify("Ошибка: " + str(error))


def box(draw, rect, title, value="", detail=""):
    draw.rounded_rectangle(rect, radius=9, fill=PANEL)
    x, y = rect[0] + 11, rect[1] + 8
    draw.text((x, y), str(title), font=SMALL, fill=MUTED)
    draw.text((x, y + 22), str(value)[:34], font=FONT, fill=WHITE)
    if detail:
        draw.text((x, y + 43), str(detail)[:48], font=SMALL, fill=MUTED)


def button(draw, rect, label, active=False):
    fill = (35, 75, 108) if active else PANEL
    draw.rounded_rectangle(rect, radius=7, fill=fill,
                           outline=ACCENT if active else (48, 62, 78), width=2 if active else 1)
    bounds = draw.textbbox((0, 0), label, font=SMALL)
    x = (rect[0] + rect[2] - (bounds[2] - bounds[0])) / 2
    y = (rect[1] + rect[3] - (bounds[3] - bounds[1])) / 2 - 1
    draw.text((x, y), label, font=SMALL, fill=WHITE)


def render():
    image = Image.new("RGB", (WIDTH, HEIGHT), BG)
    d = ImageDraw.Draw(image)
    if PAGE == "home":
        box(d, (8, 8, CONTENT-8, 92), "WALLVISION",
            STATUS.get("active_panel_name", "Нет данных"),
            "Активная видеостена · " + str(STATUS.get("active_streams", 0)) + " потоков")
        box(d, (8, 100, CONTENT//2-4, 178), "КАМЕРЫ",
            str(len(CAMERAS)), "Настроено в WallVision")
        box(d, (CONTENT//2+4, 100, CONTENT-8, 178), "ПАНЕЛИ",
            str(len(PANELS)), "Конфигурация WallVision")
        box(d, (8, 186, CONTENT-8, 252), "СОСТОЯНИЕ",
            "Пауза" if STATUS.get("paused") else "Работа",
            "CPU " + (str(round(STATUS.get("cpu_temp_c") or 0, 1)) + " °C"))
        button(d, (8, 262, 105, 308), "ПАУЗА" if not STATUS.get("paused") else "ПУСК")
        button(d, (112, 262, 210, 308), "СЕТКА")
        button(d, (217, 262, 315, 308), "ТВ")
        button(d, (322, 262, CONTENT-8, 308), "НАЗАД")
    elif PAGE == "panels":
        visible = PANELS[SCROLL:SCROLL+6]
        for i, panel in enumerate(visible):
            y = 8 + i*48
            button(d, (8, y, CONTENT-8, y+41),
                   panel.get("name", panel.get("id", "Панель"))[:32],
                   panel.get("id") == STATUS.get("active_panel"))
        button(d, (8, 278, CONTENT//2-4, 312), "ВВЕРХ")
        button(d, (CONTENT//2+4, 278, CONTENT-8, 312), "ВНИЗ")
    elif PAGE == "cameras":
        visible = CAMERAS[SCROLL:SCROLL+6]
        for i, camera in enumerate(visible):
            y = 8 + i*48
            name = camera.get("name", "Камера")
            button(d, (8, y, CONTENT-8, y+41), name[:30],
                   name == STATUS.get("fullscreen_camera"))
        button(d, (8, 278, CONTENT//2-4, 312), "В СЕТКУ")
        button(d, (CONTENT//2+4, 278, CONTENT-8, 312), "ВВЕРХ/ВНИЗ")
    elif PAGE == "system":
        cpu = STATUS.get("cpu_temp_c")
        ram_total = STATUS.get("memory_total_bytes") or 0
        ram_free = STATUS.get("memory_available_bytes") or 0
        disk_total = STATUS.get("root_storage_total_bytes") or 0
        disk_free = STATUS.get("root_storage_available_bytes") or 0
        box(d, (8, 8, CONTENT//2-4, 82), "ТЕМПЕРАТУРА CPU",
            f"{cpu:.1f} °C" if isinstance(cpu, (int, float)) else "—")
        box(d, (CONTENT//2+4, 8, CONTENT-8, 82), "ЗАГРУЗКА CPU",
            f"{STATUS.get('cpu_load_percent') or 0:.1f} %")
        box(d, (8, 90, CONTENT//2-4, 164), "ПАМЯТЬ",
            f"{(ram_total-ram_free)/1048576:.0f}/{ram_total/1048576:.0f} MB" if ram_total else "—")
        box(d, (CONTENT//2+4, 90, CONTENT-8, 164), "НАКОПИТЕЛЬ",
            f"{(disk_total-disk_free)/1e9:.1f}/{disk_total/1e9:.1f} GB" if disk_total else "—")
        box(d, (8, 172, CONTENT-8, 236), "РАБОТА",
            STATUS.get("uptime", "—"), "Версия " + str(STATUS.get("software_version", "—")))
        button(d, (8, 248, CONTENT-8, 306), "ОБНОВИТЬ ДАННЫЕ")
    elif PAGE == "display":
        percent = DISPLAY.get("brightness_percent")
        box(d, (8, 8, CONTENT-8, 86), "ФИЗИЧЕСКИЙ ДИСПЛЕЙ",
            "Обнаружен" if DISPLAY.get("available") else "Не обнаружен",
            DISPLAY.get("message", "")[:48])
        box(d, (8, 94, CONTENT-8, 158), "ЯРКОСТЬ",
            (str(percent) + " %") if percent is not None else "Недоступно",
            "Нажмите слева/справа для изменения")
        button(d, (8, 166, CONTENT//2-4, 210), "− 10 %")
        button(d, (CONTENT//2+4, 166, CONTENT-8, 210), "+ 10 %")
        button(d, (8, 220, CONTENT//2-4, 264), "ДИСПЛЕЙ ВКЛ")
        button(d, (CONTENT//2+4, 220, CONTENT-8, 264), "ДИСПЛЕЙ ВЫКЛ")
        button(d, (8, 274, CONTENT-8, 312), "ОБНОВИТЬ")
    # Five navigation tabs plus a dedicated always-visible power button.
    d.rectangle((CONTENT, 0, WIDTH, HEIGHT), fill=NAV_BG)
    for i, (name, label) in enumerate((("home","ДОМ"),("panels","ПАН"),("cameras","КАМ"),
                                       ("system","СИС"),("display","ЭКР"))):
        y = 2 + i*51
        button(d, (CONTENT+3, y, WIDTH-3, y+46), label, PAGE == name)
    button(d, (CONTENT+3, HEIGHT-55, WIDTH-3, HEIGHT-3), "ВЫКЛ ЭКРАН")
    if MESSAGE and time.monotonic() - MESSAGE_AT < 4:
        d.rectangle((5, HEIGHT-19, CONTENT-5, HEIGHT-2), fill=BG)
        d.text((8, HEIGHT-18), MESSAGE, font=SMALL, fill=ACCENT)
    rgb = np.asarray(image, dtype=np.uint8)
    pixels = ((rgb[:,:,0].astype(np.uint16)>>3)<<11) | \
              ((rgb[:,:,1].astype(np.uint16)>>2)<<5) | (rgb[:,:,2].astype(np.uint16)>>3)
    with open(FB, "wb") as stream:
        stream.write(pixels.astype("<u2", copy=False).tobytes())


def map_touch(x, y):
    sx = round((x-X_MIN)*(WIDTH-1)/max(1, X_MAX-X_MIN))
    sy = round((y-Y_MIN)*(HEIGHT-1)/max(1, Y_MAX-Y_MIN))
    return max(0, min(WIDTH-1, sx)), max(0, min(HEIGHT-1, sy))


def handle_touch(raw_x, raw_y):
    global PAGE, SCROLL, LAST_ACTIVITY, DISPLAY_ASLEEP
    LAST_ACTIVITY = time.monotonic()
    x, y = map_touch(raw_x, raw_y)
    # First touch after blanking wakes the panel only; it must not trigger an
    # underlying control accidentally.
    if DISPLAY_ASLEEP:
        try:
            DISPLAY = api("/api/monitor/display", "PUT", {"powered": True})
            DISPLAY_ASLEEP = False
            notify("Дисплей включён")
            render()
        except Exception as error:
            notify("Не удалось включить дисплей: " + str(error))
        return
    if x >= CONTENT:
        if y >= HEIGHT-58:
            try:
                DISPLAY = api("/api/monitor/display", "PUT", {"powered": False})
                DISPLAY_ASLEEP = True
            except Exception as error:
                notify("Не удалось выключить дисплей: " + str(error))
            return
        PAGE = ["home", "panels", "cameras", "system", "display"][min(4, y//51)]
        SCROLL = 0
        refresh()
        return
    if PAGE == "home":
        if y >= 262:
            if x < 105:
                action("/api/pause" if not STATUS.get("paused") else "/api/resume")
            elif x < 210:
                action("/api/grid")
            elif x < 315:
                action("/api/tv/show")
            else:
                action("/api/tv/return")
    elif PAGE == "panels":
        if y >= 278:
            SCROLL = max(0, SCROLL-1) if x < CONTENT//2 else min(max(0, len(PANELS)-6), SCROLL+1)
        else:
            index = SCROLL + max(0, (y-8)//48)
            if index < len(PANELS):
                action("/api/panels/" + PANELS[index]["id"] + "/activate")
    elif PAGE == "cameras":
        if y >= 278:
            if x < CONTENT//2:
                action("/api/grid")
            else:
                SCROLL = min(max(0, len(CAMERAS)-6), SCROLL+1)
        else:
            index = SCROLL + max(0, (y-8)//48)
            if index < len(CAMERAS):
                action("/api/fullscreen", {"camera": CAMERAS[index]["name"]})
    elif PAGE == "system" and y >= 248:
        refresh()
    elif PAGE == "display":
        if y < 94:
            refresh()
        elif 166 <= y < 210:
            current = DISPLAY.get("brightness_percent")
            if current is not None:
                value = max(0, min(100, current + (10 if x >= CONTENT//2 else -10)))
                try:
                    DISPLAY = api("/api/monitor/display", "PUT", {"brightness_percent": value})
                except Exception as error:
                    notify(error)
        elif 220 <= y < 264:
            try:
                DISPLAY = api("/api/monitor/display", "PUT", {"powered": x < CONTENT//2})
            except Exception as error:
                notify(error)
        elif y >= 274:
            refresh()
    render()


def main():
    global DISPLAY, DISPLAY_ASLEEP, LAST_ACTIVITY, SETTINGS
    if not TOKEN:
        raise SystemExit("WALLVISION_RESTART_TOKEN is not available; touchscreen UI disabled")
    if not os.path.exists(FB) or not os.path.exists(TOUCH):
        raise SystemExit("SPI framebuffer or touchscreen input is absent")
    refresh()
    DISPLAY_ASLEEP = DISPLAY.get("powered") is False
    LAST_ACTIVITY = time.monotonic()
    if not DISPLAY_ASLEEP:
        render()
    fd = os.open(TOUCH, os.O_RDONLY | os.O_NONBLOCK)
    event_format = "<llHHi"
    event_size = struct.calcsize(event_format)
    buffer = bytearray()
    last_x, last_y, pressed = 2000, 2000, False
    last_refresh = time.monotonic()
    try:
        while True:
            try:
                chunk = os.read(fd, 256)
                if chunk:
                    buffer.extend(chunk)
            except BlockingIOError:
                pass
            while len(buffer) >= event_size:
                _, _, ev_type, code, value = struct.unpack(event_format, buffer[:event_size])
                del buffer[:event_size]
                if ev_type == 3 and code == 0:
                    last_x = value
                elif ev_type == 3 and code == 1:
                    last_y = value
                elif ev_type == 1 and code == 330:
                    if value == 1:
                        pressed = True
                    elif value == 0 and pressed:
                        pressed = False
                        try:
                            handle_touch(last_x, last_y)
                        except Exception as error:
                            notify(error)
                            render()
            now = time.monotonic()
            idle_timeout = int(SETTINGS.get("monitor_idle_timeout_seconds", 300) or 0)
            if (not DISPLAY_ASLEEP and idle_timeout > 0
                    and now - LAST_ACTIVITY >= idle_timeout
                    and DISPLAY.get("power_supported")):
                try:
                    DISPLAY = api("/api/monitor/display", "PUT", {"powered": False})
                    DISPLAY_ASLEEP = True
                except Exception as error:
                    notify("Автовыключение: " + str(error))
            if now - last_refresh >= 5:
                try:
                    refresh()
                    if not DISPLAY_ASLEEP:
                        render()
                except Exception as error:
                    notify("API: " + str(error))
                    if not DISPLAY_ASLEEP:
                        render()
                last_refresh = now
            time.sleep(0.01)
    finally:
        os.close(fd)


if __name__ == "__main__":
    main()
