"""Takes out each part of a fix, one at a time, and says which ones no test sees.

A test written with a fix may pass without it. So each part of the fix (a
condition, a call, a line) is taken out alone, in a copy of the tree, and the
unit tests run there: one must fail. They do not see what only a browser runs,
as a snippet of the page: build the server without that part, and run its
matrix with that binary.

The parts are a Python file, which need not be kept, with a list of them: a
name, the file, a text of it, and that text without the part.

    LOG = "src/handler/cdp_domains/log/mod.rs"
    PARTS = [
        ("what goes is counted", LOG, "            self.left_out += 1;\\n", ""),
        ("errors go last", LOG, "m.is_error() == error", "true"),
    ]

Usage (from the repository root):
    python3 -I tests/undo.py parts.py [--only part of a name ...] [--jobs N]
        [--timeout SECONDS] [--run "cargo test --lib bounded"]

Each job has a copy of the tree, what is not committed included, and a target
directory of its own, in target/undo. The next run uses them again, and they
take some 2 GB each: delete target/undo at the end.

Prints a line as each part is done: SEEN, with the tests that failed (one that
fails by chance sees nothing: read which), or ALIVE, when all passed. BUILD is
a part without which the code does not compile, and PLACE one whose text is not
once in its file. Exits 1 unless every part is SEEN.
"""

import argparse
import concurrent.futures
import os
import queue
import re
import runpy
import shlex
import shutil
import signal
import subprocess
import sys
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "tests", "differential"))

from targets import at_once  # noqa: E402

COPIES = os.path.join(ROOT, "target", "undo")
FAILED = re.compile(r"^    ([\w:]+)$", re.M)


def sources():
    """The files git has or would take, as they are now."""
    listed = subprocess.run(["git", "ls-files", "-coz", "--exclude-standard"], cwd=ROOT, check=True, capture_output=True, text=True)
    return {name for name in listed.stdout.split("\0") if os.path.isfile(os.path.join(ROOT, name))}


class Copy:
    """A copy of the tree, where the tests run."""

    def __init__(self, number, args):
        home = os.path.join(COPIES, str(number))
        self.tree, self.temporary = os.path.join(home, "tree"), os.path.join(home, "tmp")
        self.command = shlex.split(args.run)
        self.env = {**os.environ, "CARGO_TARGET_DIR": os.path.join(home, "target"),
                    "CARGO_TERM_COLOR": "never", "TMPDIR": self.temporary}
        wanted = sources()
        for folder, _, names in os.walk(self.tree):
            for path in (os.path.join(folder, name) for name in names):
                if os.path.relpath(path, self.tree) not in wanted:
                    os.remove(path)
        for name in wanted:
            source, copy = os.path.join(ROOT, name), os.path.join(self.tree, name)
            with open(source, "rb") as file:
                now = file.read()
            # Only what changed, as cargo builds again what is newer.
            if os.path.exists(copy):
                with open(copy, "rb") as file:
                    if file.read() == now:
                        continue
            os.makedirs(os.path.dirname(copy), exist_ok=True)
            with open(copy, "wb") as file:
                file.write(now)

    def put(self, path, text):
        with open(os.path.join(self.tree, path), "w", encoding="utf-8", newline="") as file:
            file.write(text)

    def tests(self, timeout=None):
        """What the tests say, and whether they pass. Those that hang are ended, and do not."""
        shutil.rmtree(self.temporary, ignore_errors=True)
        os.makedirs(self.temporary)
        with subprocess.Popen(self.command, cwd=self.tree, env=self.env, text=True, errors="replace", start_new_session=True,
                              stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as run:
            try:
                said = run.communicate(timeout=timeout)[0]
            except subprocess.TimeoutExpired:
                # The test itself too, which cargo runs.
                os.killpg(run.pid, signal.SIGKILL)
                return "they hang", False
        return said, run.returncode == 0

    def without(self, path, text, instead, timeout):
        """How the tests go without a part: what the line of it says."""
        with open(os.path.join(self.tree, path), encoding="utf-8", newline="") as file:
            source = file.read()
        if source.count(text) != 1:
            return "PLACE", "%d times in %s" % (source.count(text), path)
        self.put(path, source.replace(text, instead))
        try:
            said, passed = self.tests(timeout)
        finally:
            self.put(path, source)
        if "error: could not compile" in said:
            return "BUILD", next(line for line in said.splitlines() if line.startswith("error"))
        return ("ALIVE", "") if passed else ("SEEN", failures(said))


def failures(said):
    """The tests that failed, by their last names."""
    return ", ".join(sorted({name.split("::")[-1] for name in FAILED.findall(said)})) or said[-300:].replace("\n", " | ")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("parts")
    parser.add_argument("--only", action="append", help="part of a name; repeat it for more")
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--timeout", type=float, default=400, help="the seconds after which tests hang")
    parser.add_argument("--run", default="cargo test --lib")
    args = parser.parse_args()
    parts = [part for part in runpy.run_path(args.parts)["PARTS"] if any(only in part[0] for only in args.only or [""])]
    waiting, unseen = queue.SimpleQueue(), []
    for part in parts:
        waiting.put(part)

    def work(number):
        """Takes out what waits, one part after another, in the copy of `number`."""
        copy = Copy(number, args)
        said, passed = copy.tests()
        if not passed:
            raise RuntimeError("the tests fail with every part in its place: " + failures(said))
        while not stopped:
            try:
                name, path, text, instead = waiting.get_nowait()
            except queue.Empty:
                return
            started = time.monotonic()
            how, more = copy.without(path, text, instead, args.timeout)
            unseen.extend([name] * (how != "SEEN"))
            print("%-5s %-40s %3.0f s  %s" % (how, name, time.monotonic() - started, more[:200]), flush=True)

    stopped = []
    with at_once(concurrent.futures.ThreadPoolExecutor(args.jobs)) as pool:
        try:
            for run in [pool.submit(work, number) for number in range(1, min(args.jobs, len(parts)) + 1)]:
                run.result()
        finally:
            stopped.append(True)
    print("Undo: %d part(s), %d that no test sees%s" % (len(parts), len(unseen), ": " + ", ".join(unseen) if unseen else ""))
    return 1 if unseen or not parts else 0


if __name__ == "__main__":
    sys.exit(main())
