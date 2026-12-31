"""What checks and probes run on, several at once: the arguments that run.py
and probe.py share, `--part`, by which a long matrix is split, and whether the
machine's network changed meanwhile."""

import argparse
import contextlib
import multiprocessing
import os
import socket
import threading
import time

BROWSERS = ("chrome", "firefox")


def default_jobs():
    """Half the machine's threads, 16 at most: what runs mostly waits for a browser."""
    return max(1, min(16, (os.cpu_count() or 2) // 2))


def add_targets(parser):
    parser.add_argument("--jobs", type=int, default=default_jobs())
    parser.add_argument("--browser", action="append", choices=BROWSERS, help="default: both")
    parser.add_argument("--bin", action="append", help="repeat it to compare versions")
    parser.add_argument("--repeat", type=int, default=1)
    parser.add_argument("--visible", action="store_true")


def targets(args):
    """Each `(browser, binary or None, round)` of `args`."""
    binaries = [os.path.abspath(path) for path in args.bin or []] or [None]
    return [(browser, binary, turn) for browser in args.browser or BROWSERS for binary in binaries
            for turn in range(args.repeat)]


@contextlib.contextmanager
def at_once(pool):
    """`pool`, which starts no more of what waits in it once it is interrupted:
    left to itself it runs all of it first. What a thread of it runs is
    interrupted too; a process of it is ended, and its server with it."""
    with pool:
        try:
            yield pool
        except BaseException:
            pool.shutdown(wait=False, cancel_futures=True)
            for process in multiprocessing.active_children():
                process.terminate()
            raise


class Network:
    """When an interface of the machine last came or went, as a container's does
    as it starts and ends: Chrome then gives up the requests under way in every
    page (`ERR_NETWORK_CHANGED`), and what fails meanwhile tells nothing."""

    def __init__(self):
        self.changed = 0.0
        threading.Thread(target=self.watch, daemon=True).start()

    def watch(self):
        known = socket.if_nameindex()
        while True:
            time.sleep(0.2)
            now = socket.if_nameindex()
            if now != known:
                known, self.changed = now, time.monotonic()

    def run(self, once, tries=3):
        """What `once()` gives, `(result, whether it passed)`, run again when it
        failed as the network changed; and what each failed run before gave."""
        before = []
        while True:
            started = time.monotonic()
            result, passed = once()
            if passed or self.changed < started or len(before) + 1 == tries:
                return result, passed, before
            before.append(result)


def named(binary):
    """How a line names `binary`: by its path, as two builds may have one name."""
    return os.path.relpath(binary)


def part(text):
    """`K/N` as `(K, N)`."""
    chosen, parts = map(int, text.split("/"))
    if not 1 <= chosen <= parts:
        raise argparse.ArgumentTypeError("K goes from 1 to N")
    return chosen, parts


def add_part(parser):
    parser.add_argument("--part", type=part, default="1/1", help="K/N: one cell of every N, from the Kth")


def in_part(index, chosen):
    """Whether the cell at `index` (from 0) is one of `chosen`, a `part`."""
    return index % chosen[1] == chosen[0] - 1
