"""Runs a probe on every browser and binary at once.

A probe is a function that says how the server answers in one case, written
to look into an issue or to compare versions. It is given a server of its
own, headless, whose `browser` attribute names its browser, and a site
(tests/compare/siteserver.py), and returns what to print:

    import sys
    sys.path.insert(0, "tests/differential")
    import probe

    def title(server, site):
        server.call("navigate", {"url": site.url("/basic.html")})
        return server.call("evaluate_js", {"expression": "document.title"}).short()

    probe.main(title)

Usage (from the repository root):
    python3 title.py [--browser chrome|firefox] [--bin PATH ...] [--repeat N]
        [--jobs N] [--visible]

Prints, per browser and binary, each answer once with how many rounds gave
it and how long they took, an exception as an answer. `probe.main(function,
["--local"])` starts the server with more arguments; `None` for them gives
the function the command instead of a server, for one that starts its own.
"""

import argparse
import collections
import concurrent.futures
import multiprocessing
import os
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path[:0] = [HERE, os.path.join(ROOT, "tests", "compare")]

from mcp_client import Server  # noqa: E402
from siteserver import Site  # noqa: E402
from targets import add_targets, at_once, named, targets  # noqa: E402


def run_one(function, extra, target, visible):
    """The seconds `function` took on `target` and what it returned."""
    browser, binary, _ = target
    command = [binary or os.path.join(ROOT, "target", "debug", "browser-control-mcp"), "--browser", browser,
               *(extra or []), *([] if visible else ["--headless"])]
    site = Site()
    server = None
    started = time.monotonic()
    try:
        if extra is None:
            said = function(command, site)
        else:
            server = Server(command, timeout=120)
            server.browser = browser
            started = time.monotonic()
            said = function(server, site)
    except Exception as error:
        said = "%s: %s" % (type(error).__name__, error)
    took = time.monotonic() - started
    if server:
        server.close()
    site.stop()
    return took, str(said)


def main(function, extra=()):
    parser = argparse.ArgumentParser()
    add_targets(parser)
    args = parser.parse_args()
    answers = collections.OrderedDict()
    # A process each: the client reads in the main thread of its process.
    with at_once(concurrent.futures.ProcessPoolExecutor(args.jobs, multiprocessing.get_context("fork"))) as pool:
        runs = [(target, pool.submit(run_one, function, extra, target, args.visible)) for target in targets(args)]
        for (browser, binary, _), run in runs:
            took, said = run.result()
            answers.setdefault((browser, binary), collections.OrderedDict()).setdefault(said, []).append(took)
    for (browser, binary), said in answers.items():
        for text, times in said.items():
            print("%s%s: %d of %d, %s s: %s" % (
                browser, " " + named(binary) if binary else "", len(times), args.repeat,
                "-".join(sorted({"%.1f" % min(times), "%.1f" % max(times)}, key=float)), text), flush=True)
