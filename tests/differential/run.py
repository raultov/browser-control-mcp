"""Runs differential checks on both browsers, many at once.

Each check launches browsers of its own, on ports and in directories of its
own, and mostly waits for them. Give the longest first: the last to start
decides when a run ends.

Prints a PASS or FAIL line per check and browser, in the order given,
whatever ended first, and under a FAIL what failed.

Usage (from the repository root):
    python3 -I tests/differential/run.py [--jobs N] [--visible]
        [--browser chrome|firefox] [--bin PATH ...] [--repeat N]
        "matrix.py [arguments] # what it checks" ...

`--bin`, given more than once, runs each check with each binary, which
compares versions; `--repeat` runs each check N times, which measures a
failure that comes and goes. A check that fails as the machine's network
changes runs again, and its line says so. Exits 1 when a check fails.
"""

import argparse
import concurrent.futures
import os
import re
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

from targets import Network, add_targets, at_once, named, targets  # noqa: E402

FAILED = re.compile(r"^FAIL|failure|^  ")


def told(target, args):
    """How a line names `target`: the binary and the round only when there are several."""
    browser, binary, turn = target
    return ", ".join([browser] + ([named(binary)] if len(args.bin or []) > 1 else [])
                     + (["%d of %d" % (turn + 1, args.repeat)] if args.repeat > 1 else []))


def run_one(check, target, args, network):
    """The lines that tell how `check` went on `target`, and whether it passed."""
    command, _, title = check.partition(" # ")
    script, *arguments = command.split()
    browser, binary, _ = target
    flags = (["--bin", binary] if binary else []) + (["--visible"] if args.visible else [])

    def once():
        done = subprocess.run(
            [sys.executable, "-I", os.path.join(HERE, script), *arguments, "--browser", browser, *flags],
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace")
        said = done.stdout.splitlines()
        # A check that did not get to its cells says why in its last line.
        return " | ".join([text for text in said if FAILED.search(text)] or said[-1:]), done.returncode == 0

    started = time.monotonic()
    failures, passed, before = network.run(once)
    line = "%s differential %s (%s)%s, %.0f s" % (
        "PASS" if passed else "FAIL", title or command, told(target, args),
        " again, as the network changed" if before else "", time.monotonic() - started)
    failed = [failures] * (not passed) + ["before: " + text for text in before]
    return "\n      ".join([line, *failed]), passed


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("checks", nargs="+")
    add_targets(parser)
    args = parser.parse_args()
    network = Network()
    with at_once(concurrent.futures.ThreadPoolExecutor(max_workers=args.jobs)) as pool:
        runs = [pool.submit(run_one, check, target, args, network) for check in args.checks for target in targets(args)]
        failures = 0
        for run in runs:
            line, passed = run.result()
            failures += not passed
            print(line, flush=True)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
