"""Shows which folders use the most space. Arrows move, Enter opens, Backspace goes up, Q quits."""

import curses
import os
import sys
import threading


def human(n):
    for unit in ("B", "KB", "MB", "GB"):
        if n < 1024:
            return f"{n:.0f} {unit}" if unit == "B" else f"{n:.1f} {unit}"
        n /= 1024
    return f"{n:.1f} TB"


def measure(path, device, stop):
    """Bytes on disk below path, without crossing into other filesystems."""
    total, stack = 0, [path]
    while stack and not stop.is_set():
        here = stack.pop()
        try:
            info = os.lstat(here)
            if info.st_dev != device:
                continue
            total += info.st_blocks * 512
            if os.path.isdir(here) and not os.path.islink(here):
                stack.extend(entry.path for entry in os.scandir(here))
        except OSError:
            continue
    return total


class Scan:
    def __init__(self, path):
        self.path = path
        self.stop = threading.Event()
        self.sizes = {}
        self.done = False
        threading.Thread(target=self.run, daemon=True).start()

    def run(self):
        try:
            entries = list(os.scandir(self.path))
            device = os.lstat(self.path).st_dev
        except OSError:
            entries, device = [], 0
        for entry in entries:
            if self.stop.is_set():
                return
            is_dir = entry.is_dir(follow_symlinks=False)
            self.sizes[entry.name] = (measure(entry.path, device, self.stop), is_dir)
        self.done = True


def main(screen, path):
    curses.curs_set(0)
    curses.use_default_colors()
    screen.timeout(200)
    scan, cursor, top = Scan(path), 0, 0
    while True:
        height, width = screen.getmaxyx()
        rows = sorted(scan.sizes.copy().items(), key=lambda kv: -kv[1][0])
        total = sum(size for _, (size, _) in rows)
        cursor = max(0, min(cursor, len(rows) - 1))
        view = max(1, height - 3)
        top = min(max(top, cursor - view + 1), cursor)
        screen.erase()
        state = "" if scan.done else "  counting..."
        screen.addnstr(0, 0, f"{scan.path}  {human(total)}{state}", width - 1, curses.A_BOLD)
        for y, (name, (size, is_dir)) in enumerate(rows[top : top + view]):
            share = size / total if total else 0
            bar = ("█" * round(share * 20)).ljust(20, "·")
            text = f"{human(size):>10} {bar} {share:>4.0%}  {name}{'/' if is_dir else ''}"
            style = curses.A_REVERSE if top + y == cursor else 0
            screen.addnstr(y + 1, 0, text.ljust(width - 1), width - 1, style)
        screen.addnstr(height - 1, 0, "Enter open  Backspace up  Q quit", width - 1, curses.A_DIM)
        key = screen.getch()
        target = None
        if key in (ord("q"), 27):
            return
        elif key == curses.KEY_UP:
            cursor -= 1
        elif key == curses.KEY_DOWN:
            cursor += 1
        elif key == curses.KEY_NPAGE:
            cursor += view
        elif key == curses.KEY_PPAGE:
            cursor -= view
        elif key in (10, curses.KEY_RIGHT) and rows and rows[cursor][1][1]:
            target = os.path.join(scan.path, rows[cursor][0])
        elif key in (curses.KEY_BACKSPACE, 127, 8, curses.KEY_LEFT):
            target = os.path.dirname(scan.path)
        if target and target != scan.path:
            scan.stop.set()
            scan, cursor, top = Scan(target), 0, 0


if __name__ == "__main__":
    os.environ.setdefault("ESCDELAY", "25")
    curses.wrapper(main, os.path.abspath(sys.argv[1] if len(sys.argv) > 1 else os.path.expanduser("~")))
