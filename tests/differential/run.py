"""Runs differential checks on both browsers, several at once.

Each check launches browsers of its own, on ports and in directories of its
own, and mostly waits for them. One that measures how long a reply takes is
to be run alone (`--jobs 1`): the others would slow it down.

Prints a PASS or FAIL line per check and browser, in the order given,
whatever ended first, and under a FAIL what failed.

Usage (from the repository root):
    python3 -I tests/differential/run.py [--jobs 4] [--visible]
        "matrix.py [arguments]:what it checks" ...
Exits 1 when a check fails.
"""

import argparse
import concurrent.futures
import os
import re
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
FAILED = re.compile(r"^FAIL|failure|^  ")


def run_one(check, browser, flags):
    """The lines that tell how `check` went on `browser`, and whether it passed."""
    command, _, title = check.partition(":")
    script, *arguments = command.split()
    started = time.monotonic()
    done = subprocess.run(
        [sys.executable, "-I", os.path.join(HERE, script), *arguments, "--browser", browser, *flags],
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace")
    passed = done.returncode == 0
    line = "%s differential %s (%s), %.0f s" % (
        "PASS" if passed else "FAIL", title, browser, time.monotonic() - started)
    if not passed:
        # A check that did not get to its cells says why in its last line.
        said = done.stdout.splitlines()
        line += "\n      " + " | ".join([text for text in said if FAILED.search(text)] or said[-1:])
    return line, passed


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("checks", nargs="+")
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()
    flags = ["--visible"] if args.visible else []
    with concurrent.futures.ThreadPoolExecutor(max_workers=args.jobs) as pool:
        runs = [pool.submit(run_one, check, browser, flags)
                for check in args.checks for browser in ("chrome", "firefox")]
        failures = 0
        for run in runs:
            line, passed = run.result()
            failures += not passed
            print(line, flush=True)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
