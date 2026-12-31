"""Runs the reproductions of closed GitHub issues (saved by fetch.py) against
the server, and fails when one of them shows its bug again.

Each reproduction runs as its issue says, "from the repository root": in a
scratch directory holding its files, `tests` and `README.md` (links to this
repository's) and `target/release/browser-control-mcp` (a link to the binary under test),
so its relative paths work unchanged. Its bug is back when its output
matches the issue's regular expression, or when it exits with a code other
than 0 and the issue says it exits with 1 while the bug is present; when the
issue says both, a script that exits with 0 passes, whatever it printed. A
reproduction that does not finish in time fails too.

Usage (from the repository root):
    python3 -I tests/regressions/run.py [--bin target/debug/browser-control-mcp]
        [--family top-level-await|headers|secrets|websockets|console|other]
        [--issue N ...] [--jobs N] [--timeout 300]
"""

import argparse
import concurrent.futures
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(os.path.dirname(HERE), "differential"))

from targets import Network  # noqa: E402

ROOT = os.path.dirname(os.path.dirname(HERE))

# Reproductions whose check still fails by design: the issue was closed
# with a documented deviation, or as outside what the feature promises (the
# README's "Scope of the convenience features"). Reported as SKIP, never run.
CHANGED_BY_DESIGN = {
    181: "--secrets masks whole values only: a value cut by evaluate_js's 100 000-character limit is a part of one",
    182: "--secrets masks whole values only: an inspect_dom window chosen to end inside a value shows a part of one",
    183: "--secrets masks whole values only: a value cut by inspect_dom's 100 000-character limit is a part of one",
    185: "Firefox cannot pause a popup: its WebSocket frames before the debugger attaches are not recorded (documented)",
    186: "Firefox cannot pause a popup: a socket that opens and ends before the debugger attaches is not recorded "
         "(documented); the popup of a popup is recorded like any popup once attached",
    188: "code over 64 KB runs once as written: the browser's error is the answer, with a note on the limit "
         "(a second run after a runtime error would run the code before it twice)",
    221: "1.1.0: an evaluate_js error is what the browser reported, without a line and column (they pointed into "
         "the server's wrapper as often as into the code); the script checks the position",
    252: "1.1.0: a Map or a Set is described (`Map(1)`, value null), no longer previewed; the script checks "
         "the Date inside the preview",
    264: "1.1.0: an Error or a Map is described (`Error: m`, `Map(1)`, value null), no longer previewed; "
         "the script wants a preview",
    105: "the redirected request is still sent under --local; the tab is checked where it ended and "
         "sent back to about:blank, which the script's 0-requests criterion does not see",
    108: "Firefox's offline emulation fails mocked routes; documented, and set_offline and mock_route say so",
    116: "CDP cannot drop one history entry: Chrome's history.length still counts the blank creation page "
         "when the page pushState()s while loading (documented), which the script checks",
    # mock_route upstream was removed in 1.0.0-rc.1. #194 and #195 also
    # happened with a plain mock: make e2e checks those (status 299, and
    # remove_route with 50 requests in flight).
    215: "a checked radio asked for 'false' now fails the field without a click (a click does not uncheck a radio); "
         "the script parses a success reply and exits with an error on the failure",
    194: "its script uses mock_route upstream, removed in 1.0.0-rc.1 (make e2e checks a plain mock with status 299)",
    195: "its script uses mock_route upstream, removed in 1.0.0-rc.1 (make e2e checks remove_route with 50 requests in flight)",
    196: "its script uses mock_route upstream, removed in 1.0.0-rc.1",
    197: "its script uses mock_route upstream, removed in 1.0.0-rc.1",
    237: "emulate calls sent at once that set the same option run in no set order: one of them wins (documented; "
         "tests/differential/pipelined_matrix.py checks that one does), and the script wants the last sent",
    238: "Firefox lets a tab in the background write the clipboard with user_gesture (documented; make e2e checks "
         "both browsers), and the script wants it refused",
    241: "Firefox reports a request the page canceled after its answer as completed, so a closed EventSource has no "
         "'canceled by the page' (documented; tests/differential/outcome_matrix.py skips that cell, saying why)",
    247: "Firefox reports the request of an <object> or <embed> document and nothing after it, so it stays pending "
         "(documented; tests/differential/outcome_matrix.py skips those cells, saying why; make e2e checks the "
         "status navigate lost with it)",
    251: "an error the agent's code raises is the agent's: evaluate_js fails with what the browser reports, and the "
         "line and column the server adds are a hint, not promised (documented), which the script wants",
    277: "code run as a function body returns its last expression statement's value (documented: the description "
         "now says so, as the README did), and the script wants a terminal if/else's",
    279: "a var in code run as a function body ends with the call (documented: the README said it stayed global), "
         "and the script wants it kept",
    282: "Firefox's debugger has no pause for a promise rejected without a throw (documented: the README, the "
         "description and the reply say so), and the script wants a pause on Promise.reject()",
    309: "the full_page limit is 16 384 CSS pixels per side (documented: the README said image pixels), and at "
         "a device pixel ratio of 2 the script's 18 100-pixel image of a 9 050 px page is complete, with no note",
    310: "a listener added with addEventListener cannot be seen from the page's script on either browser "
         "(documented as a limit; a handler set as a property gives a ref), and the script wants one",
    319: "on Chrome a worker's own script is of no kind a route takes: Chrome's Fetch domain calls it Other "
         "(documented as a limit; tests/differential/route_type_matrix.py holds it), and the script wants it blocked",
    320: "on Chrome a scheme-less url with no script loaded binds to each script that ends with it, as any urlRegex "
         "breakpoint does (documented: the description said the first), and the script wants one pause",
    354: "the text of a console message is the browser's (README, 'The console and network logs carry what the "
         "browser reports'): Firefox gives two Error arguments of one call without their messages, and the script "
         "wants Chrome's text",
    355: "the text of a console message is the browser's (README, 'The console and network logs carry what the "
         "browser reports'): a number's notation is not promised, and the script wants Chrome's console's",
    371: "before its script loads, Firefox pauses at the exact column given or never, and takes no breakpoint without "
         "one (documented: the README, the reply and the error say so), and the script wants a pause for column 0 of "
         "an indented line",
    434: "Firefox gives a throttled transfer each second's bytes at once and sends uploads in whole pieces of 32 768 "
         "bytes, so those of slow-3g and fast-3g go faster than the profile's rate (documented in docs/BEHAVIOUR.md; "
         "4g goes at its rate, tests/differential/emulate_matrix.py), and the script wants a fast-3g one at its rate",
    257: "a revoked Proxy cannot be returned: Chrome reads its `then` as `await` does and Firefox's serialiser "
         "fails on it, so the call fails with that TypeError (documented; tests/differential/value_matrix.py "
         "skips that cell, saying why, and checks one inside an object, an array, a Map and a Set)",
}


def issues(families, numbers):
    base = os.path.join(HERE, "issues")
    found = []
    for name in sorted(os.listdir(base), key=int):
        with open(os.path.join(base, name, "meta.json")) as meta:
            info = json.load(meta)
        if families and info["family"] not in families:
            continue
        if numbers and info["number"] not in numbers:
            continue
        found.append((os.path.join(base, name), info))
    return found


def serial(directory, info):
    """Whether a reproduction must run alone: it writes a page into the
    shared test site, or it measures time or memory, which other browsers
    running beside it would skew."""
    if re.search(r"SLOW|QUADRATIC|RSS|ratio", info["bug_regex"]):
        return True
    for name in os.listdir(directory):
        if not os.path.isfile(os.path.join(directory, name)):
            continue  # a __pycache__ a reproduction left
        with open(os.path.join(directory, name), errors="replace") as source:
            text = source.read()
        if re.search(r"'tests', 'compare', 'site'|tests/compare/site", text):
            return True
    return False


def run_one(network, directory, info, binary, timeout):
    """[`reproduced`], once more when it failed as the machine's network changed."""
    def once():
        said = reproduced(directory, info, binary, timeout)
        return said, said[0] != "FAIL"
    (verdict, seconds, detail), _, before = network.run(once)
    again = "again, as the network changed; before: %s. " % before[0][2] if before else ""
    return verdict, seconds, again + detail


def reproduced(directory, info, binary, timeout):
    """`(verdict, seconds, detail)` of one reproduction."""
    if info["number"] in CHANGED_BY_DESIGN:
        return "SKIP", 0.0, CHANGED_BY_DESIGN[info["number"]]
    scratch = tempfile.mkdtemp(prefix="bcm-regression-%d-" % info["number"])
    started = time.time()
    try:
        for name in os.listdir(directory):
            if name != "meta.json" and os.path.isfile(os.path.join(directory, name)):
                shutil.copy(os.path.join(directory, name), scratch)
        os.symlink(os.path.join(ROOT, "tests"), os.path.join(scratch, "tests"))
        # A reproduction of a sentence of the README reads it (#248).
        os.symlink(os.path.join(ROOT, "README.md"), os.path.join(scratch, "README.md"))
        os.makedirs(os.path.join(scratch, "target", "release"))
        os.symlink(binary, os.path.join(scratch, "target", "release", "browser-control-mcp"))
        try:
            done = subprocess.run([sys.executable] + info["command"], cwd=scratch, capture_output=True,
                                  text=True, timeout=timeout, start_new_session=True)
        except subprocess.TimeoutExpired:
            return "FAIL", time.time() - started, "no answer in %d s" % timeout
        output = done.stdout
        matched = re.search(info["bug_regex"], output, re.M)
        failed_exit = info["exit_on_bug"] and done.returncode != 0
        # An issue saying the script exits with 1 and prints the expression
        # while the bug is present names both: a script that exits with 0
        # says the bug is gone, though its output still matches an
        # expression written loosely (#304's matches with the note too).
        if matched and info["exit_on_bug"] and done.returncode == 0:
            matched = None
        elapsed = time.time() - started
        if matched or failed_exit:
            why = ("matches %r" % matched.group(0)[:80]) if matched else "exit code %d" % done.returncode
            tail = " | ".join((output + done.stderr).strip().splitlines()[-4:])[:400]
            return "FAIL", elapsed, "%s: %s" % (why, tail)
        return "PASS", elapsed, ""
    finally:
        shutil.rmtree(scratch, ignore_errors=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--family", action="append", default=[])
    parser.add_argument("--issue", type=int, action="append", default=[])
    # They mostly wait for a browser: half the machine's threads, 16 at most.
    parser.add_argument("--jobs", type=int, default=max(1, min(16, (os.cpu_count() or 2) // 2)))
    parser.add_argument("--timeout", type=int, default=300)
    args = parser.parse_args()
    binary = os.path.abspath(args.bin)
    if not os.path.exists(binary):
        print("no binary at %s: build it first" % binary)
        return 2
    selected = issues(set(args.family), set(args.issue))
    alone = [(d, i) for d, i in selected if serial(d, i)]
    together = [(d, i) for d, i in selected if not serial(d, i)]
    failures, network = 0, Network()
    for batch, jobs in ((together, args.jobs), (alone, 1)):
        with concurrent.futures.ThreadPoolExecutor(max_workers=jobs) as pool:
            futures = {pool.submit(run_one, network, d, i, binary, args.timeout): i for d, i in batch}
            for future in concurrent.futures.as_completed(futures):
                info = futures[future]
                verdict, seconds, detail = future.result()
                failures += verdict == "FAIL"
                print("%s #%d %s (%s, %.0f s)%s" % (verdict, info["number"], info["title"][:70], info["family"],
                                                  seconds, "\n      " + detail if detail else ""), flush=True)
    print("regressions: %d reproduction(s), %d failure(s)" % (len(selected), failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
