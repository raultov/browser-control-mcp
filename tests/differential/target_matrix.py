"""Every per-tab feature in every kind of target a tab has, on one browser.

A tab is not one document: its frames (of its origin and of another one,
which Chrome runs in a process of its own), its dedicated workers and the
popups it opens are each a target of their own, which each browser reports
apart. A feature built and tested on the document misses the others: the
issues about network logs and mocked routes were mostly such cells
(#75, #141, #163, #167, #172, #173, #178, #185, #186, #199, #200), each
found one at a time. This runs the table at once.

Owners: the document, a same-origin iframe, a cross-origin iframe, a
cross-origin iframe inside a same-origin one, a dedicated worker, a worker
that worker started (#217), a worker that started an idle one of its own
(#223), a worker of a cross-origin iframe, a popup (its own tab), the
tab's service worker (#211, #213; a cell Firefox reports to no protocol
the server reads is skipped, saying why: `GAPS`).
Features: a console message, an uncaught error with its stack, each also
from a script the owner imported (a <script src>, importScripts: #207), a
thrown value that is not an error, listed with the value (#219), the same
error thrown 30 times at once, each listed once and oldest first (#218),
an unhandled rejection whose reason is null (#223), a
message the owner logs while it loads, right after the tab moved to another
site (#206), a request in the network log, a redirect hop with its status
and Location, a mocked request answered by a route of the tab, and one a
route fails (#212). Each must be listed exactly once: a cell found by
presence alone missed the duplicates (#207). The tab's settings too, which
the issues about emulation were mostly cells of (#225, #227, #231): what
emulate sets (user agent, time zone and locale; a window's position, its
colour scheme and reduced motion, print media; the network throttling, by
the latency of a request: #366), set before the owner starts (print media
once it loaded), and set_offline. WebSockets have their own table
(ws_matrix.py).

Usage (from the repository root):
    python3 -I tests/differential/target_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only owner/feature] [--feature F ...]
        [--part K/N]
`--part 2/3` runs the second of every three cells: the longest table, which
`make e2e` splits to run its parts at once.
Exits 1 when a cell fails.
"""

import argparse
import json
import os
import sys
import time
from urllib.parse import quote

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402
from siteserver import Site  # noqa: E402

OWNERS = ["document", "iframe-same-origin", "iframe-cross-origin", "iframe-nested",
          "worker", "worker-nested", "worker-parent", "worker-in-cross-iframe", "popup",
          "service-worker"]
FEATURES = ["console", "console-imported", "uncaught", "uncaught-imported", "thrown-value", "burst",
            "rejection-null", "load", "request", "redirect", "mock", "abort",
            "emulate", "geolocation", "media", "print", "throttled", "offline"]

# What the `emulate` and `geolocation` cells set on the tab before the
# owner loads, and what the owner must then see.
EMULATED_TZ, EMULATED_LOCALE, POSITION = "Asia/Tokyo", "fr-FR", (10.5, 20.25)
# What the `media`, `print` and `throttled` cells set, and the media a
# window must then read. 4g's latency is 165 ms, and a request to this
# server takes a few without it.
SETTINGS = {
    "media": {"color_scheme": "dark", "reduced_motion": True},
    "print": {"media": "print"},
    "throttled": {"network_throttling": "4g"},
}
MEDIA = {"media": {"dark": True, "reduce": True, "print": False},
         "print": {"dark": False, "reduce": False, "print": True}}
LATENCY_4G = 165
# The latency of slow-3g, the slowest profile: a busy machine makes a
# request under 4g take some hundreds of ms more, never that.
LATENCY_SLOW_3G = 2000

# The cells a browser reports to no protocol the server reads, or where it
# does not apply what the server sets, and why (each in the README's
# feature matrix): skipped, not failed. Firefox's tab watcher reports
# neither a service worker's uncaught errors nor its own requests
# (measured on Firefox 160, bidi-lite's README): its console calls only.
SW_ERRORS = "Firefox reports a service worker's uncaught errors to no protocol the server reads"
SW_REQUESTS = "Firefox reports a service worker's own requests to no protocol the server reads"
GAPS = {
    ("firefox", "service-worker", feature): reason
    for features, reason in (
        (("uncaught", "uncaught-imported", "thrown-value", "burst", "rejection-null"), SW_ERRORS),
        (("request", "redirect", "mock", "abort"), SW_REQUESTS))
    for feature in features
}
GAPS[("firefox", "worker-nested", "emulate")] = "Firefox: a worker another worker started keeps the real user agent"
GAPS[("chrome", "worker-nested", "offline")] = "Chrome: a worker another worker started still reaches the network offline"
GAPS[("chrome", "worker-nested", "throttled")] = "Chrome: a worker another worker started is not throttled"
for _owner in ("iframe-cross-origin", "iframe-nested"):
    GAPS[("firefox", _owner, "geolocation")] = "Firefox: a frame of another origin reads no position"

# Firefox leaves a worker's navigator.onLine true offline (its requests
# fail): the offline cell checks the requests only there.
ONLINE_KEPT = {("firefox", owner) for owner in ("worker", "worker-nested", "worker-parent", "worker-in-cross-iframe")}

# The cells that do not apply, on either browser: skipped, saying why.
NO_GEOLOCATION = "a worker has no navigator.geolocation"
NO_MEDIA = "a worker has no matchMedia"
SHARED_SW = "the service worker serves every tab of its origin: no tab's %s reaches it"
OWN_TAB = "a popup is a tab of its own: emulate sets the tab it is given"
WORKER_OWNERS = ("worker", "worker-nested", "worker-parent", "worker-in-cross-iframe", "service-worker")
NOT_APPLICABLE = {
    **{(owner, "geolocation"): NO_GEOLOCATION for owner in WORKER_OWNERS},
    **{(owner, feature): NO_MEDIA for owner in WORKER_OWNERS for feature in MEDIA},
    ("service-worker", "emulate"): SHARED_SW % "emulation",
    ("service-worker", "throttled"): SHARED_SW % "emulation",
    ("service-worker", "offline"): SHARED_SW % "offline switch",
    **{("popup", feature): OWN_TAB for feature in ("emulate", "geolocation", *SETTINGS)},
}

# How many times the `burst` cell throws its error.
BURST = 30

# The page's worker parameter of the owners that are one.
WORKERS = {"worker": "?worker=1", "worker-nested": "?worker=nested", "worker-parent": "?worker=parent"}

# Waits for the owner's answer to the command of `token`.
WAIT = """
await new Promise((resolve, reject) => {
  const done = e => { const t = String(e.data); if (t.startsWith('done:%(token)s:')) { window.answered = performance.now(); resolve(t.slice(%(skip)d)); } };
  addEventListener('message', done);
  setTimeout(() => reject(new Error('no answer from the owner')), 10000);
})"""


class Cell:
    def __init__(self, server, site, browser, owner, feature, n):
        self.server, self.site, self.owner, self.feature = server, site, owner, feature
        self.browser = browser
        self.token = "t%d%s" % (n, feature[:3])
        self.tab = None

    def call(self, tool, args):
        if self.tab:
            args = {**args, "tab_id": self.tab}
        return self.server.call(tool, args)

    def js(self, expression, gesture=False):
        reply = self.server.call("evaluate_js", {"expression": expression, "user_gesture": gesture})
        if reply.is_error:
            raise RuntimeError("evaluate_js: " + reply.text.strip()[:200])
        return json.loads(reply.text[reply.text.index("{"):]).get("value")

    def owner_page(self, other_origin, query=""):
        base = self.site.other_origin if other_origin else self.site.url
        return base("/probe.html" + query)

    def own_query(self, query=""):
        """`query` with the owner's `onload` token, for the `load` cell."""
        if self.feature != "load":
            return query
        return query + ("&" if query else "?") + "onload=" + self.token

    def open(self):
        """Loads the owner; the expression that posts a command to it. For
        `load`, the tab first shows another site: the owner's page is the
        first of its site."""
        if self.feature == "load":
            self.server.call("navigate", {"url": self.site.other_origin("/basic.html")})
        top = "/probe.html" + (self.own_query(WORKERS[self.owner]) if self.owner in WORKERS else
                               self.own_query("?sw=1") if self.owner == "service-worker" else
                               self.own_query() if self.owner == "document" else "")
        self.server.call("navigate", {"url": self.site.url(top)})
        if self.owner == "service-worker":
            self.js("await window.swReady; 1")
            return "window"
        frame = {
            "iframe-same-origin": self.owner_page(False, self.own_query()),
            "iframe-cross-origin": self.owner_page(True, self.own_query()),
            "iframe-nested": self.owner_page(False, "?child=" + quote(self.owner_page(True, self.own_query()), safe="")),
            "worker-in-cross-iframe": self.owner_page(True, self.own_query("?worker=1")),
        }.get(self.owner)
        if frame:
            self.js("await new Promise(r => { const f = document.createElement('iframe'); f.id = 'o'; f.onload = r;"
                    " f.allow = 'geolocation'; f.src = %s; document.body.append(f); });"
                    " await new Promise(r => setTimeout(r, 500)); 1"
                    % json.dumps(frame))
            return "document.getElementById('o').contentWindow"
        if self.owner == "popup":
            self.js("window.pop = window.open(%s); await new Promise(r => setTimeout(r, 1000)); 1"
                    % json.dumps(self.owner_page(False, self.own_query())), gesture=True)
            listed = self.server.call("list_tabs", {}).text
            listed = json.loads(listed[listed.index("{"):])
            self.tab = next(t["tab_id"] for t in listed["tabs"] if t["tab_id"] != listed["active_tab_id"])
            return "window.pop"
        time.sleep(0.5 if self.owner in WORKERS else 0)
        return "window"

    def command(self, target, command):
        prefix = "done:%s:" % self.token
        return self.js("%s.postMessage(%s, '*'); %s" % (target, json.dumps(command), WAIT % {
            "token": self.token, "skip": len(prefix)}))

    def timed(self, target, command):
        """How long the owner takes to answer `command`, in ms (the page's
        clock)."""
        self.js("window.sent = performance.now(); 1")
        self.command(target, command)
        return self.js("window.answered - window.sent")

    def until(self, tool, args, check, seconds=6):
        text = ""
        for _ in range(int(seconds / 0.5)):
            text = self.call(tool, args).text
            if check(text):
                return True, text
            time.sleep(0.5)
        return False, text

    def once(self, tool, args, check, seconds=6):
        """`until` the reply holds what `check` wants, then once more a
        moment later: a copy coming late from another feed shows then."""
        ok, text = self.until(tool, args, check, seconds)
        if not ok:
            return ok, text
        time.sleep(1)
        text = self.call(tool, args).text
        return check(text), text

    def logged(self, words, stacked=False, level=None):
        """A check that the console lists one message with `words` (with a
        stack, at `level`), read from its details: a duplicate is no
        repeat of the same line."""
        def check(text):
            if "{" not in text:
                return False
            found = [m for m in json.loads(text[text.index("{"):]).get("messages", [])
                     if words in m.get("text", "")]
            return (len(found) == 1 and (not stacked or "\n    at " in found[0]["text"])
                    and (level is None or found[0].get("level") == level))
        return check

    def burst(self, words):
        """A check that the console lists `BURST` messages with `words`,
        none before an older one (by their own timestamps)."""
        def check(text):
            if "{" not in text:
                return False
            stamps = [m["timestamp"] for m in json.loads(text[text.index("{"):]).get("messages", [])
                      if words in m.get("text", "")]
            return len(stamps) == BURST and stamps == sorted(stamps)
        return check

    def requested(self, token, status=None, failed=False):
        """A check that the network log lists one request with `token`
        (answered `status`, or failed)."""
        def check(text):
            if "{" not in text:
                return False
            found = [r for r in json.loads(text[text.index("{"):]).get("requests", {}).values()
                     if token in r.get("url", "")]
            if len(found) != 1:
                return False
            return bool(found[0].get("error")) if failed else found[0].get("response_status") == status
        return check

    def env(self, target):
        """What the owner sees of the tab's emulation and network switch."""
        return json.loads(self.command(target, "env:" + self.token))

    def run(self):
        # Set before the owner loads: each kind of target must get it as it
        # starts (an iframe as it attaches, a worker as it is created).
        if self.feature == "emulate":
            self.server.call("emulate", {"user_agent": "QA-UA-" + self.token, "timezone": EMULATED_TZ,
                                         "locale": EMULATED_LOCALE})
        if self.feature == "geolocation":
            self.server.call("emulate", {"geolocation": {"latitude": POSITION[0], "longitude": POSITION[1]}})
        # But print, once it loaded: a Chrome tab can lose it as it
        # navigates (docs/BEHAVIOUR.md, emulate).
        late = self.feature == "print"
        target = self.open() if late else None
        if self.feature in SETTINGS:
            set_up = self.server.call("emulate", SETTINGS[self.feature])
            if set_up.is_error:
                return False, set_up.text
        target = target or self.open()
        token = self.token
        details = {"include_details": True}
        if self.feature == "emulate":
            seen = self.env(target)
            wanted = {"ua": "QA-UA-" + token, "tz": EMULATED_TZ, "locale": EMULATED_LOCALE}
            return {k: seen.get(k) for k in wanted} == wanted, json.dumps(seen)
        if self.feature == "geolocation":
            where = self.command(target, "geo:" + token)
            return where == "%s,%s" % POSITION, where
        if self.feature in MEDIA:
            seen = self.env(target)
            return seen.get("media") == MEDIA[self.feature], json.dumps(seen)
        if self.feature == "throttled":
            took = self.timed(target, "fetch:%s:/api/echo?slow=%s" % (token, token))
            return LATENCY_4G <= took < LATENCY_SLOW_3G, "the request took %d ms" % took
        if self.feature == "offline":
            # Set once the owner loaded (a page cannot load offline).
            self.call("set_offline", {"offline": True})
            answer = self.command(target, "fetch:%s:/api/echo?offline=%s" % (token, token))
            online = self.env(target).get("online")
            kept = (self.browser, self.owner) in ONLINE_KEPT
            return answer.startswith("failed") and online is kept, "%s; onLine %s" % (answer, online)
        if self.feature in ("console", "console-imported"):
            imported = self.feature == "console-imported"
            self.command(target, ("ilog:" if imported else "log:") + token)
            words = ("probe-lib-log " if imported else "probe-log ") + token
            return self.once("get_console_logs", details, self.logged(words, level="log"))
        if self.feature == "load":
            return self.once("get_console_logs", details, self.logged("probe-onload " + token))
        if self.feature in ("uncaught", "uncaught-imported"):
            imported = self.feature == "uncaught-imported"
            self.command(target, ("ithrow:" if imported else "throw:") + token)
            words = ("probe-lib-throw " if imported else "probe-throw ") + token
            return self.once("get_console_logs", details, self.logged(words, stacked=True))
        if self.feature == "thrown-value":
            self.command(target, "throwvalue:" + token)
            return self.once("get_console_logs", details, self.logged("probe-value " + token, level="error"))
        if self.feature == "burst":
            self.command(target, "burst:%s:%d" % (token, BURST))
            return self.once("get_console_logs", {"limit": 1000, **details}, self.burst("probe-burst " + token))
        if self.feature == "rejection-null":
            # The reason names no cell: the tab's earlier messages go first.
            self.call("get_console_logs", {"clear": True, "limit": 1000})
            self.command(target, "rejectnull:" + token)

            def rejected(text):
                # Firefox words the reason `uncaught exception: null`.
                if "{" not in text:
                    return False
                messages = json.loads(text[text.index("{"):]).get("messages", [])
                first = [(m, m.get("text", "").split("\n")[0]) for m in messages]
                found = [m for m, line in first
                         if line.startswith("Uncaught (in promise) ") and line.endswith(" null")]
                return len(found) == 1 and found[0].get("level") == "error"
            return self.once("get_console_logs", details, rejected)
        if self.feature == "request":
            self.command(target, "fetch:%s:/api/echo?probe=%s" % (token, token))
            return self.once("get_network_logs", {"url_filter": token, **details}, self.requested(token, 200))
        if self.feature == "redirect":
            to = quote("/api/echo?probe=%s" % token, safe="")
            self.command(target, "fetch:%s:/redirect?to=%s" % (token, to))

            def hop(text):
                if "{" not in text:
                    return False
                requests = json.loads(text[text.index("{"):]).get("requests", {})
                hops = [h for r in requests.values() for h in r.get("redirects", [])]
                return any(h.get("status") == 302 and h.get("location") for h in hops)
            return self.until("get_network_logs", {"url_filter": token, "include_details": True}, hop)
        if self.feature == "mock":
            self.call("mock_route", {"url_pattern": "*mocked=%s*" % token, "body": "MOCKED"})
            answer = self.command(target, "fetch:%s:/api/echo?mocked=%s" % (token, token))
            if answer != "200 MOCKED":
                return False, answer
            return self.once("get_network_logs", {"url_filter": token, **details}, self.requested(token, 200))
        if self.feature == "abort":
            self.call("mock_route", {"url_pattern": "*aborted=%s*" % token, "abort": True})
            answer = self.command(target, "fetch:%s:/api/echo?aborted=%s" % (token, token))
            if not answer.startswith("failed TypeError"):
                return False, answer
            return self.once("get_network_logs", {"url_filter": token, **details},
                             self.requested(token, failed=True))
        raise ValueError(self.feature)

    def close(self):
        if self.feature in ("mock", "abort"):
            self.call("remove_route", {})
        if self.feature == "offline":
            self.call("set_offline", {"offline": False})
        if self.feature in ("emulate", "geolocation", *SETTINGS):
            self.server.call("emulate", {"reset": True})
        if self.owner == "service-worker":
            self.js("await navigator.serviceWorker.getRegistrations()"
                    ".then(all => Promise.all(all.map(r => r.unregister()))); 1")
        if self.tab:
            self.server.call("close_tab", {"tab_id": self.tab})


def run_cell(server, site, browser, owner, feature, n):
    cell = Cell(server, site, browser, owner, feature, n)
    try:
        ok, text = cell.run()
        detail = "" if ok else text.strip().replace("\n", " | ")[:220]
    except Exception as error:  # a cell that cannot run is a failure
        ok, detail = False, str(error)[:220]
    finally:
        try:
            cell.close()
        except Exception:
            pass
    return ("PASS" if ok else "FAIL"), detail


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="owner/feature")
    parser.add_argument("--feature", action="append", default=[], help="only these features (repeatable)")
    parser.add_argument("--part", default="1/1", help="K/N: one cell of every N, from the Kth")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()
    part, parts = map(int, args.part.split("/"))
    if not 1 <= part <= parts:
        parser.error("--part %s: K goes from 1 to N" % args.part)

    command = [args.bin, "--browser", args.browser, "--tool-groups", "network,emulation"]
    command += [] if args.visible else ["--headless"]
    site = Site()
    server = Server(command, timeout=120)
    failures = cells = 0
    try:
        for row, owner in enumerate(OWNERS):
            for column, feature in enumerate(FEATURES):
                if (row * len(FEATURES) + column) % parts != part - 1:
                    continue
                if args.only and args.only != "%s/%s" % (owner, feature):
                    continue
                if args.feature and feature not in args.feature:
                    continue
                cells += 1
                gap = GAPS.get((args.browser, owner, feature)) or NOT_APPLICABLE.get((owner, feature))
                if gap:
                    print("SKIP %-24s %-9s %s" % (owner, feature, gap), flush=True)
                    continue
                verdict, detail = run_cell(server, site, args.browser, owner, feature, cells)
                failures += verdict == "FAIL"
                print("%s %-24s %-9s %s" % (verdict, owner, feature, detail), flush=True)
    finally:
        server.close()
        site.stop()
    print("Target matrix (%s): %d cells, %d failure(s)" % (args.browser, cells, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
