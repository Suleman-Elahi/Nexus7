"""Conway's Game of Life. Space pauses, R starts over, Q quits."""

import curses
import os
import random


def step(cells, width, height):
    counts = {}
    for x, y in cells:
        for dx in (-1, 0, 1):
            for dy in (-1, 0, 1):
                if dx or dy:
                    spot = ((x + dx) % width, (y + dy) % height)
                    counts[spot] = counts.get(spot, 0) + 1
    return {spot for spot, n in counts.items() if n == 3 or (n == 2 and spot in cells)}


def main(screen):
    curses.curs_set(0)
    curses.use_default_colors()
    screen.timeout(80)
    cells, size, paused, age = set(), None, False, 0
    while True:
        rows, columns = screen.getmaxyx()
        width, height = columns // 2, (rows - 1)
        key = screen.getch()
        if key in (ord("q"), 27):
            return
        if key == ord(" "):
            paused = not paused
        if key == ord("r") or size != (width, height):
            size, age = (width, height), 0
            cells = {(x, y) for x in range(width) for y in range(height) if random.random() < 0.25}
        elif not paused:
            cells, age = step(cells, width, height), age + 1
        screen.erase()
        for x, y in cells:
            if y < height and x * 2 + 1 < columns - 1:
                screen.addstr(y, x * 2, "██")
        state = "paused" if paused else f"generation {age}"
        screen.addnstr(rows - 1, 0, f"{state}, {len(cells)} alive   Space pause  R restart  Q quit", columns - 1, curses.A_DIM)


if __name__ == "__main__":
    os.environ.setdefault("ESCDELAY", "25")
    curses.wrapper(main)
