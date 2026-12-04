"""Drive the release binaries against synthetic logs in a private test home."""

import argparse
import csv
import datetime as dt
import json
import os
import queue
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from contextlib import contextmanager
from itertools import cycle
from pathlib import Path

import psutil
import pyte
from PIL import Image, ImageChops, ImageGrab, ImageOps, ImageStat

WINDOWS = sys.platform == "win32"
# Windows release text needs a larger OCR input at the hosted desktop DPI.
OCR_SCALE = 3 if WINDOWS else 2
SOURCES = ["--offline", "--no-history", "--sources=claude,qwen"]
TIMEOUT = 45


def fixture(root):
    # Use today's local calendar date so the same fixture exercises the widget
    # and weekly charts at any time of year or in any runner time zone.
    noon = dt.datetime.now().replace(hour=12, minute=0, second=0, microsecond=0)
    for source, entries in [("claude", [(0, 34000), (3, 15000)]), ("qwen", [(0, 8000), (1, 3000)])]:
        directory = root / (".claude/projects/ci-fixture" if source == "claude" else ".qwen")
        directory.mkdir(parents=True)
        for days_ago, count in entries:
            name = f"ci-{source}-{days_ago}"
            timestamp = (noon - dt.timedelta(days=days_ago)).astimezone().isoformat()
            usage = {"input_tokens": count - 1000, "output_tokens": 1000}
            if source == "claude":
                record = {
                    "sessionId": name,
                    "timestamp": timestamp,
                    "message": {"id": name, "model": "claude-sonnet-4", "usage": usage},
                }
            else:
                record = {"timestamp": timestamp, "model": "gpt-5", "usage": usage}
            (directory / f"{name}.jsonl").write_text(json.dumps(record) + "\n", encoding="utf-8")
    return {
        **os.environ,
        "HOME": str(root),
        "USERPROFILE": str(root),
        "APPDATA": str(root / "appdata"),
        "LOCALAPPDATA": str(root / "localappdata"),
        "CLAUDE_DATA_DIR": str(root / ".claude"),
        "QWEN_DATA_DIR": str(root / ".qwen"),
        "TOKENWHOR_CONFIG_DIR": str(root / "config"),
        "TOKENWHOR_DATA_DIR": str(root / "data"),
        "XDG_CONFIG_HOME": str(root / "config"),
        "XDG_DATA_HOME": str(root / "share"),
        "TOKENWHOR_THEME": "champagne-dark",
        "TOKENWHOR_OFFLINE": "1",
        "TERM": "xterm-256color",
    }


def run(args, *, check=False, **options):
    return subprocess.run(
        args, check=check, capture_output=True, text=True, encoding="utf-8", timeout=15, **options,
    )


def check_json(binary, env, evidence, timings):
    start = time.perf_counter()
    result = run([binary, *SOURCES, "--json"], env=env)
    (evidence / "cli.json").write_text(result.stdout, encoding="utf-8")
    (evidence / "cli.stderr.log").write_text(result.stderr, encoding="utf-8")
    result.check_returncode()
    report = json.loads(result.stdout)
    totals = report["totals"]
    actual = (
        totals["sessions"],
        totals["tokens"]["total"],
        totals["tokens"]["input"],
        totals["tokens"]["output"],
    )
    assert actual == (4, 60000, 56000, 4000), totals
    rows = {
        item["id"]: (item["sessions"], item["tokens"])
        for item in report["harnesses"]
    }
    assert rows == {"claude": (2, 49000), "qwen": (2, 11000)}, rows
    timings["cli_json_seconds"] = time.perf_counter() - start


def check_tui(binary, env, evidence, timings, first_launch=False):
    args = [] if first_launch else SOURCES
    start = time.perf_counter()
    if WINDOWS:
        from winpty import PtyProcess

        terminal = PtyProcess.spawn([str(binary), *args], env=env, dimensions=(38, 120))

        def read():
            return terminal.read(4096)

        send = terminal.write
    else:
        import pexpect

        terminal = pexpect.spawn(
            str(binary), args, env=env, dimensions=(38, 120), encoding="utf-8",
        )
        terminal.delaybeforesend = None

        def read():
            try:
                return terminal.read_nonblocking(4096, timeout=0.25)
            except pexpect.TIMEOUT:
                return ""
            except pexpect.EOF as error:
                raise EOFError from error

        send = terminal.send

    chunks = queue.Queue()

    def receive():
        try:
            while terminal.isalive():
                chunks.put(read())
        except EOFError:
            pass
        finally:
            chunks.put(None)

    screen = pyte.Screen(120, 38)
    if not WINDOWS:
        # Respond to Crossterm's cursor-position query as a real terminal does.
        screen.write_process_input = send
    stream = pyte.Stream(screen)
    reader = threading.Thread(target=receive, daemon=True)
    reader.start()

    def expect(label, *markers):
        file = evidence / f"tui-{label}.txt"
        deadline = time.monotonic() + TIMEOUT
        while time.monotonic() < deadline:
            try:
                chunk = chunks.get(timeout=0.25)
            except queue.Empty:
                continue
            if chunk is None:
                break
            stream.feed(chunk)
            frame = "\n".join(line.rstrip() for line in screen.display) + "\n"
            file.write_text(frame, encoding="utf-8")
            if all(marker in frame for marker in markers):
                return
        raise AssertionError(f"TUI {label} did not render {markers}; see {file.name}")

    try:
        if first_launch:
            expect("welcome", "Get started")
            send("\r")
            for label, title in (("storage", "Keep it local"), ("agents", "Add or locate an agent"),
                                 ("profile", "Review setup")):
                expect(label, title)
                send("kk\r")  # Continue/Review immediately precedes Back.
            expect("review", "Save and open dashboard")
            send("\r")
        expect("overview", "60.0K tokens", "4 sessions", "Claude Code", "Qwen Code")
        timings["tui_first_data_seconds"] = time.perf_counter() - start
        send("2")
        expect("graphs-tokens", "Daily tokens", "Day inspector", "42.0K", "34,000")
        send("m")
        expect("graphs-sessions", "Daily sessions", "Day inspector")
        send("]")
        expect("graphs-plot", "Daily sessions", "plot Trace")
        send("q")
        if WINDOWS:
            deadline = time.monotonic() + 10
            while terminal.isalive() and time.monotonic() < deadline:
                time.sleep(0.05)
        else:
            reader.join(timeout=10)
            assert not reader.is_alive(), "TUI output was still open after it received q"
        assert not terminal.isalive(), "TUI did not exit when it received q"
        assert terminal.exitstatus == 0, f"TUI exit status {terminal.exitstatus}"
    finally:
        terminal.close()


def wait_for(description, action, process=None):
    deadline = time.monotonic() + TIMEOUT
    while time.monotonic() < deadline:
        if process is not None and process.poll() is not None:
            raise AssertionError(f"{description}: desktop exited with {process.returncode}")
        result = action()
        if result:
            return result
        time.sleep(0.20)
    raise AssertionError(f"Timed out waiting for {description}")


class Desktop:
    def __init__(self):
        if WINDOWS:
            import ctypes
            ctypes.windll.user32.SetProcessDPIAware()
            from pywinauto import Desktop as WindowsDesktop

            if not ctypes.windll.user32.FindWindowW("Shell_TrayWnd", None):
                raise RuntimeError(
                    "Explorer's taskbar is unavailable. Run from an unlocked interactive "
                    "Windows session (for GitHub, dispatch with interactive-self-hosted)."
                )
            self.win32 = WindowsDesktop(backend="win32")
            self.uia = WindowsDesktop(backend="uia")
        else:
            wait_for("XFCE window manager", lambda: run(
                ["xprop", "-root", "_NET_SUPPORTING_WM_CHECK"]
            ).stdout.find("window id #") >= 0)

    def window(self, process, title):
        processes = [process.pid, *(child.pid for child in children(process))]
        for pid in processes:
            rect = self.window_by_pid(pid, title)
            if rect is not None:
                return rect
        return None

    def window_by_pid(self, pid, title):
        if WINDOWS:
            from win32gui import ClientToScreen, GetClientRect

            for window in self.win32.windows(process=pid, visible_only=True):
                if window.window_text() == title:
                    # GetWindowRect includes invisible resize borders where a
                    # screenshot picks up text from the desktop behind the app.
                    left, top, right, bottom = GetClientRect(window.handle)
                    self.input_window = window
                    return (*ClientToScreen(window.handle, (left, top)),
                            *ClientToScreen(window.handle, (right, bottom)))
            return None

        result = run(["xdotool", "search", "--onlyvisible", "--all", "--pid", str(pid),
                      "--name", f"^{title}$"])
        if result.returncode:
            return None
        return self.x11_rect(result.stdout.splitlines()[-1])

    @staticmethod
    def x11_rect(window_id):
        result = run(["xwininfo", "-id", window_id])
        if result.returncode:
            return None
        x, y, width, height = map(int, re.findall(
            r"(?:Absolute upper-left [XY]|Width|Height):\s*(-?\d+)", result.stdout,
        ))
        return x, y, x + width, y + height

    @staticmethod
    def click(point):
        if WINDOWS:
            from pywinauto.mouse import click

            click(coords=point)
        else:
            run(["xdotool", "mousemove", "--sync", *map(str, point), "click", "1"]).check_returncode()

    def key(self, key):
        if WINDOWS:
            # GPUI handles shortcuts on WM_KEYDOWN. Unicode VK_PACKET input
            # only produces text. Focus the window whose frame we just checked.
            self.input_window.type_keys(key, set_foreground=True, vk_packet=False)
        else:
            run(["xdotool", "key", key]).check_returncode()

    def tray_icon(self, evidence):
        if WINDOWS:
            roots = []
            for class_name in ("Shell_TrayWnd", "NotifyIconOverflowWindow",
                               "TopLevelWindowForOverflowXamlIsland"):
                roots.extend(self.uia.windows(class_name=class_name, visible_only=True))
            chevron = None
            for root in roots:
                for element in root.descendants():
                    name = element.window_text().casefold()
                    if "tokenwhor" in name and element.is_visible():
                        rect = element.rectangle()
                        if rect.width() and rect.height():
                            return (rect.left + rect.right) // 2, (rect.top + rect.bottom) // 2
                    if name in {"show hidden icons", "notification chevron"}:
                        chevron = element
            # Overflow closes when the widget takes focus. Reopen if needed.
            if len(roots) == 1 and chevron is not None:
                chevron.click_input()
            return None

        watcher = run([
            "gdbus", "call", "--session", "--dest", "org.kde.StatusNotifierWatcher",
            "--object-path", "/StatusNotifierWatcher",
            "--method", "org.freedesktop.DBus.Properties.Get", "org.kde.StatusNotifierWatcher",
            "RegisteredStatusNotifierItems",
        ])
        if watcher.returncode or "[]" in watcher.stdout:
            return None
        panel = run(["xdotool", "search", "--onlyvisible", "--class", "^xfce4-panel$"])
        for window in panel.stdout.splitlines():
            rect = self.x11_rect(window)
            if rect is not None:
                x, y, right, bottom = rect
                if 24 <= right - x <= 60 and 24 <= bottom - y <= 60:
                    # XFCE registers the item on D-Bus before it paints the icon.
                    # Locate its amber artwork in the isolated notification area.
                    frame = ImageGrab.grab(bbox=rect).convert("RGB")
                    frame.save(evidence / "tray-panel.png")
                    red, green, blue = frame.split()
                    warm = ImageChops.darker(ImageChops.subtract(red, green),
                                             ImageChops.subtract(green, blue))
                    mark = warm.point(lambda value: 255 if value >= 20 else 0).getbbox()
                    if mark is not None:
                        return x + (mark[0] + mark[2]) // 2, y + (mark[1] + mark[3]) // 2
        return None


def normalized(text):
    return re.sub(r"[^a-z0-9]", "", text.casefold())


def read_screen(rect, path, lift_shadows, page_mode):
    image = ImageGrab.grab(bbox=rect, all_screens=WINDOWS)
    image.save(path)
    gray = ImageOps.grayscale(image)
    if ImageStat.Stat(gray).median[0] < 128:
        if lift_shadows:
            # Lift dark antialiased strokes so OCR can read the chart captions.
            gray = gray.point(lambda value: round(255 * (value / 255) ** 0.5))
        gray = ImageOps.invert(gray)
    gray = ImageOps.autocontrast(gray)
    with tempfile.TemporaryDirectory(prefix="tokenwhor-ocr-") as temp:
        input_file = Path(temp) / "ocr.png"
        gray.resize((gray.width * OCR_SCALE, gray.height * OCR_SCALE), Image.Resampling.LANCZOS).save(input_file)
        output = run(["tesseract", input_file, "stdout", "-l", "eng", "--psm", page_mode, "tsv"], check=True)
    lines = {}
    for row in csv.DictReader(output.stdout.splitlines(), delimiter="\t", quoting=csv.QUOTE_NONE):
        if row.get("level") == "5" and row["text"].strip():
            key = tuple(row[item] for item in ("block_num", "par_num", "line_num"))
            lines.setdefault(key, []).append(row)
    return lines.values()


def check_frame(desktop, process, title, label, evidence, *markers, click=None):
    path = evidence / f"{label}.png"
    missing = set(markers)
    # Sparse-text mode (11) can omit an entire widget heading on Windows.
    # Retry at native contrast and then read the window as one text block (6).
    profiles = cycle(((True, "11"), (False, "11"), (False, "6")) if WINDOWS else ((False, "11"),))

    def capture():
        nonlocal missing
        rect = desktop.window(process, title)
        if rect is None:
            return None
        lines = list(read_screen(rect, path, *next(profiles)))
        text = "\n".join(" ".join(row["text"] for row in line) for line in lines)
        path.with_suffix(".txt").write_text(text + "\n", encoding="utf-8")
        missing = {marker for marker in markers if normalized(marker) not in normalized(text)}
        if missing:
            return None
        if click is None:
            return True
        for line in lines:
            for start in range(len(line)):
                # OCR can read the button border as a separate "|" word. Only
                # click a word that contributes text to the matched label.
                if not normalized(line[start]["text"]):
                    continue
                for end in range(start + 1, len(line) + 1):
                    words = line[start:end]
                    phrase = normalized(" ".join(word["text"] for word in words))
                    if phrase == normalized(click):
                        left, top, width, height = (int(words[0][key]) for key in
                                                    ("left", "top", "width", "height"))
                        return (rect[0] + (2 * left + width) // (2 * OCR_SCALE),
                                rect[1] + (2 * top + height) // (2 * OCR_SCALE))
        return None

    try:
        return wait_for(label, capture, process)
    except AssertionError as error:
        raise AssertionError(f"{error}. Missing text: {sorted(missing)}. See {path.name}") from error


def children(process):
    try:
        return psutil.Process(process.pid).children(recursive=True)
    except psutil.NoSuchProcess:
        return []


@contextmanager
def launch(binary, args, env, evidence, label, *, defaults=SOURCES):
    with (evidence / f"{label}.log").open("wb") as log:
        process = subprocess.Popen([binary, *defaults, *args], env=env, stdout=log, stderr=log)
        try:
            yield process
        finally:
            descendants = children(process)
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait(timeout=5)
            # Tray mode starts its GPUI windows in a child process. Closing
            # the parent pipe normally shuts it down, even on a failed test.
            _, alive = psutil.wait_procs(descendants, timeout=5)
            for child in alive:
                try:
                    child.kill()
                except psutil.NoSuchProcess:
                    pass


def check_desktop(binary, env, evidence, timings):
    desktop = Desktop()
    start = time.perf_counter()
    with launch(binary, [], env, evidence, "first-launch", defaults=[]) as process:
        check_frame(desktop, process, "Tokenwhor", "desktop-welcome", evidence, "See token usage")
        desktop.key("{ENTER}" if WINDOWS else "Return")
        for label, title in (("storage", "Keep it local"), ("agents", "Which agents"),
                             ("profile", "Make this device yours")):
            check_frame(desktop, process, "Tokenwhor", f"desktop-{label}", evidence, title)
            desktop.key("{UP}" if WINDOWS else "Up")
            desktop.key("{UP}" if WINDOWS else "Up")
            desktop.key("{ENTER}" if WINDOWS else "Return")
        check_frame(desktop, process, "Tokenwhor", "desktop-review", evidence, "Review your setup")
        desktop.key("{ENTER}" if WINDOWS else "Return")
        settings = check_frame(desktop, process, "Tokenwhor", "desktop-saved", evidence,
                               "Top harnesses", "60.0K", click="Settings")
        desktop.click(settings)
        check_frame(desktop, process, "Tokenwhor", "desktop-settings", evidence,
                    "Connection", "Agents", "Profile")
    with launch(binary, [], env, evidence, "desktop") as process:
        check_frame(desktop, process, "Tokenwhor", "desktop-overview", evidence,
                    "Top harnesses", "Claude Code", "Qwen Code", "60.0K")
        timings["desktop_first_data_seconds"] = time.perf_counter() - start
        desktop.key("2")
        check_frame(desktop, process, "Tokenwhor", "desktop-graphs", evidence,
                    "All harnesses", "Peak", "42.0K")
        desktop.key("m")
        check_frame(desktop, process, "Tokenwhor", "desktop-graphs-sessions", evidence,
                    "Daily mean", "7-day total 4", "Columns")

    with launch(binary, ["--menu-bar"], env, evidence, "tray") as process:
        icon = wait_for("Tokenwhor notification icon", lambda: desktop.tray_icon(evidence), process)
        start = time.perf_counter()
        desktop.click(icon)
        qwen = check_frame(desktop, process, "Tokenwhor Widget", "widget", evidence,
                           "Today", "42.0K tokens", "Last 7 days", "Qwen Code",
                           click="Qwen Code")
        timings["widget_click_to_data_seconds"] = time.perf_counter() - start
        desktop.click(qwen)
        inspect = check_frame(desktop, process, "Tokenwhor Widget", "widget-selection", evidence,
                              "Inspect Qwen Code", click="Inspect Qwen Code")
        start = time.perf_counter()
        desktop.click(inspect)
        check_frame(desktop, process, "Tokenwhor", "widget-handoff", evidence,
                    "Local harnesses", "Selected harness", "Qwen Code", "11,000")
        assert desktop.window(process, "Tokenwhor Widget") is None, "Widget survived handoff"
        timings["widget_handoff_seconds"] = time.perf_counter() - start


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, required=True)
    parser.add_argument("--evidence", type=Path, required=True)
    parser.add_argument("--tui-only", action="store_true", help="Skip GUI for local CLI debugging")
    args = parser.parse_args()
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    suffix = ".exe" if WINDOWS else ""
    cli = args.bin_dir.resolve() / f"tokenwhor-rs{suffix}"
    desktop = args.bin_dir.resolve() / f"tokenwhor-desktop{suffix}"
    timings = {}
    try:
        with tempfile.TemporaryDirectory(prefix="tokenwhor-native-") as temp:
            env = fixture(Path(temp))
            check_json(cli, env, evidence, timings)
            with tempfile.TemporaryDirectory(prefix="tokenwhor-onboard-") as tui_home:
                check_tui(cli, fixture(Path(tui_home)), evidence, timings, first_launch=True)
            check_tui(cli, env, evidence, timings)
            if not args.tui_only:
                if not shutil.which("tesseract"):
                    raise RuntimeError("Tesseract OCR is required for the native screenshot checks")
                check_desktop(desktop, env, evidence, timings)
    finally:
        (evidence / "timings.json").write_text(json.dumps(timings, indent=2) + "\n", encoding="utf-8")
        print(f"Smoke evidence written to {evidence}")


if __name__ == "__main__":
    main()
