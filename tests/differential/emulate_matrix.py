"""Every emulate option, with two tabs, on one browser.

emulate "Emulates a device and environment in the tab": each tab its own.
The issues about it came one tab at a time: a reset of one Chrome tab took
back the geolocation permission another tab was given (#306), then a
page's popup of its site read the time zone and locale its opener was
given, was refused its own, and its reset failed (#351). Here each option
is given to a first tab (A) and another to a second (B), which is a tab
of another origin or a popup A's page opened on its site, and must hold:
A's call leaves B as it was, B's own call works and leaves A's, and A's
reset leaves B's. The third relation, `moves`, is the tab with itself: what
it is given must hold after a reload, on a page of another site, and back
and forward between them, until its reset (#366). The fourth, `frames`,
is the tab with its frames of another origin, each of them and the page
read at once and, for what Chrome keeps per renderer process, 2.5 s later:
as the tab loads another page with the same frame (#411: the frame of the
page before held the time zone and the locale for a while, and the new one
lost them as it went), removes one of two, nests them, swaps the origins of
the page and its frame, and goes back. Then a download and an upload under
each network profile must take its latency and their size at the profile's
rate, on Firefox by the whole seconds it gives them in (`rate:`, #434). Last,
what is left with a request under way, small or big, must hold nothing of what
the tab asks for next (`left:`): a page, by each way out of it, to its own
origin or another (#449: the page that came never loaded, or after what the one
before still had to get), a frame, or the request. And all of it, given at once,
must hold after each tool that reads the page or acts on it (`tools:`), and calls
of it at once: Chrome takes back the media type as a session of the page ends. A
cell a browser cannot keep is skipped, saying why (each in the README).

Usage (from the repository root):
    python3 -I tests/differential/emulate_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only option[:relation]]
Exits 1 when a cell fails.
"""

import argparse
import json
import os
import re
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path[:0] = [HERE, os.path.join(ROOT, "tests", "compare")]

from mcp_client import Server  # noqa: E402
from pipelined_matrix import at_once  # noqa: E402
from siteserver import Site  # noqa: E402

INTL = "Intl.DateTimeFormat().resolvedOptions()"
POSITION = ("new Promise(r => navigator.geolocation.getCurrentPosition(p => r(p.coords.latitude), "
            "e => r('error ' + e.code), {timeout: 2000}))")

# The profile whose latency a request to this server (a few ms) takes.
PROFILE = ("(async () => { const t = performance.now(); await (await fetch('/api/echo')).text(); "
           "const ms = performance.now() - t; return ms < 120 ? 'none' : ms < 480 ? '4g' : 'fast-3g'; })()")

# Each option: what A is given, what B is given, what the page reads, and
# the values A and B then read.
OPTIONS = {
    "viewport": ({"width": 500, "height": 400}, {"width": 600, "height": 450}, "innerWidth", 500, 600),
    "pixel-ratio": ({"device_scale_factor": 2}, {"device_scale_factor": 3}, "devicePixelRatio", 2, 3),
    "user-agent": ({"user_agent": "agent-a"}, {"user_agent": "agent-b"}, "navigator.userAgent", "agent-a", "agent-b"),
    "locale": ({"locale": "fr-FR"}, {"locale": "de-DE"}, INTL + ".locale", "fr-FR", "de-DE"),
    "timezone": ({"timezone": "Asia/Tokyo"}, {"timezone": "America/New_York"}, INTL + ".timeZone",
                 "Asia/Tokyo", "America/New_York"),
    "color-scheme": ({"color_scheme": "dark"}, {"color_scheme": "light"},
                     "matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light'", "dark", "light"),
    "reduced-motion": ({"reduced_motion": True}, {"reduced_motion": False},
                       "matchMedia('(prefers-reduced-motion: reduce)').matches", True, False),
    "print": ({"media": "print"}, {"media": "screen"}, "matchMedia('print').matches", True, False),
    "network": ({"network_throttling": "4g"}, {"network_throttling": "fast-3g"}, PROFILE, "4g", "fast-3g"),
    "geolocation": ({"geolocation": {"latitude": 10.5, "longitude": 1}},
                    {"geolocation": {"latitude": -33.5, "longitude": 151}}, POSITION, 10.5, -33.5),
}

# Each network profile: its latency (ms) and, for each way, its rate (bytes a
# second) and what Firefox gives each second, all at its start: of an upload
# whole pieces of 32 768 bytes.
RATES = {
    "slow-3g": (2000, {"download": (50_000, 50_000), "upload": (50_000, 65_536)}),
    "fast-3g": (562.5, {"download": (180_000, 180_000), "upload": (84_375, 98_304)}),
    "4g": (165, {"download": (1_012_500, 1_012_500), "upload": (168_750, 163_840)}),
}
# What is sent, in seconds at the rate, and how far its time may be (ms).
SENT, MARGIN = 3.3, 500

# The checks an option leaves out, and why.
UNCHECKED = {
    # Chrome grants the permission to every origin of the browser, and
    # an unemulated tab reads no position either way in a headless browser.
    ("geolocation", "a-leaves-b"): "the position B reads without emulation is the browser's",
    ("geolocation", "reset"): "the same",
}

# The cells a browser cannot keep, and why: skipped, not failed.
PER_PROCESS = "Chrome keeps one %s per renderer process, which a page shares with its popups of its site"
GAPS = {
    ("chrome", "locale", "popup"): PER_PROCESS % "locale",
    ("chrome", "timezone", "popup"): PER_PROCESS % "time zone",
    ("firefox", "geolocation", "frames"): "Firefox 162 gives an emulated position to the tab's own origin alone",
    ("firefox", "save_pdf", "tools"): "Firefox 162 takes the media type back as it saves a PDF, and the server does not give it again yet",
}


def read(server, tab, expression):
    # A page in the background is not given a position until shown.
    if expression == POSITION:
        server.call("switch_tab", {"tab_id": tab})
    reply = server.call("evaluate_js", {"tab_id": tab, "expression": expression}, timeout=30)
    if reply.is_error:
        raise RuntimeError("evaluate_js on %s: %s" % (tab, reply.short(120)))
    return json.loads(reply.text)["value"]


def emulate(server, tab, args):
    reply = server.call("emulate", dict(args, tab_id=tab), timeout=30)
    if reply.is_error:
        raise RuntimeError("emulate %s on %s: %s" % (json.dumps(args), tab, reply.short(160)))


def second_tab(server, site, relation):
    """Opens B: a tab of another origin, or a popup of A's page."""
    before = set(tabs(server))
    if relation == "other-origin":
        opened = server.call("open_tab", {"url": site.other_origin("/basic.html")})
        found = re.search(r"tab-\d+", opened.text)
        if found and found.group(0) not in before:
            return found.group(0)
    else:
        server.call("click_element", {"tab_id": "tab-1", "selector": "button"})
    for _ in range(100):
        new = [tab for tab in tabs(server) if tab not in before]
        if new:
            time.sleep(0.5)
            return new[0]
        time.sleep(0.1)
    raise RuntimeError("no second tab opened")


def tabs(server):
    text = server.call("list_tabs").text
    return [tab["tab_id"] for tab in json.loads(text[text.index("{"):])["tabs"]]


def cell(server, site, option, relation):
    """Runs one cell; the failed checks, empty when it holds."""
    args_a, args_b, expression, value_a, value_b = OPTIONS[option]
    server.call("navigate", {"tab_id": "tab-1", "url": site.url("/tabs.html")})
    b = second_tab(server, site, relation)
    failed = []
    try:
        checked = (option, "a-leaves-b") not in UNCHECKED
        before = read(server, b, expression) if checked else None
        emulate(server, "tab-1", args_a)
        if checked and read(server, b, expression) != before:
            failed.append("A's call reached B (%r, was %r)" % (read(server, b, expression), before))
        emulate(server, b, args_b)
        got = (read(server, "tab-1", expression), read(server, b, expression))
        if got != (value_a, value_b):
            failed.append("after B's call A and B read %r, wanted %r" % (got, (value_a, value_b)))
        emulate(server, "tab-1", {"reset": True})
        if read(server, b, expression) != value_b:
            failed.append("A's reset reached B (%r)" % read(server, b, expression))
    finally:
        server.call("close_tab", {"tab_id": b})
        server.call("emulate", {"tab_id": "tab-1", "reset": True})
    return failed


def moves(server, site, option):
    """The `moves` cell: what the tab reads after each move of its own."""
    args, _, expression, value, _ = OPTIONS[option]
    go = lambda **where: server.call("navigate", dict(where, tab_id="tab-1"))
    go(url=site.url("/kept.html"))
    before = read(server, "tab-1", expression) if (option, "reset") not in UNCHECKED else None
    emulate(server, "tab-1", args)
    failed = []
    try:
        for name, move in (
                ("at once", lambda: None),
                ("reload", lambda: server.call("reload", {"tab_id": "tab-1"})),
                ("another site", lambda: go(url=site.other_origin("/kept.html"))),
                ("back", lambda: go(history="back")),
                ("forward", lambda: go(history="forward"))):
            moved = move()
            if moved is not None and moved.is_error:
                raise RuntimeError("%s: %s" % (name, moved.short(160)))
            got = read(server, "tab-1", expression)
            if got != value:
                failed.append("%s: read %r, wanted %r" % (name, got, value))
    finally:
        server.call("emulate", {"tab_id": "tab-1", "reset": True})
    if before is not None and read(server, "tab-1", expression) != before:
        failed.append("the reset left %r (was %r)" % (read(server, "tab-1", expression), before))
    return failed


# What a frame of another origin is given: all but the page's viewport.
FRAMED = [option for option in OPTIONS if option not in ("viewport", "pixel-ratio")]
# What Chrome keeps per renderer process, which another frame may hold.
PROCESS_WIDE = ("locale", "timezone")

# A page asks each of its frames for the value of an expression, and a
# frame answers with its own and its frames'.
ASK = """<script>
const ask = (frame, code) => new Promise(done => {
  const id = Math.random(), late = setTimeout(() => done(['no answer']), 8000);
  addEventListener('message', function got(e) {
    if (e.data.answers !== id) return;
    clearTimeout(late); removeEventListener('message', got); done(e.data.values);
  });
  frame.contentWindow.postMessage({ asks: id, code }, '*');
});
const all = async code => [await (0, eval)(code), ...(await Promise.all(Array.from(document.querySelectorAll('iframe'), f => ask(f, code)))).flat()];
addEventListener('message', async e => { if (e.data.asks) e.source.postMessage({ answers: e.data.asks, values: await all(e.data.code) }, '*'); });
</script>"""


def framed_pages():
    """A server of pages whose path is the frames they hold, each on the
    other of its two hosts: `/a/bc` is a page with a frame and in it two,
    whatever the letters."""
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            here = self.headers["Host"].split(":")[0]
            other = "http://%s:%d" % ("localhost" if here == "127.0.0.1" else "127.0.0.1", self.server.server_port)
            held, _, inner = self.path.split("?")[0].strip("/").partition("/")
            frames = "".join("<iframe allow=geolocation src='%s/%s?%s'></iframe>" % (other, inner, name) for name in held)
            page = "{}" if self.path.startswith("/api/") else (
                "<!doctype html><link rel=icon href=data:,><body>%s%s" % (ASK, frames))
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(page)))
            self.end_headers()
            self.wfile.write(page.encode())

    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd


def frames(server, pages, option):
    """The `frames` cell: what the page and its frames of another origin
    read after each change of them."""
    args, _, expression, value, _ = OPTIONS[option]
    url = lambda host, path: "http://%s:%d/%s" % (host, pages.server_port, path)
    go = lambda **where: server.call("navigate", dict(where, tab_id="tab-1"))
    run = lambda code: server.call("evaluate_js", {"tab_id": "tab-1", "expression": code})
    go(url=url("127.0.0.1", "a"))
    time.sleep(0.5)
    emulate(server, "tab-1", args)
    failed = []
    try:
        for name, move, count in (
                ("at once", lambda: None, 2),
                ("another page with the frame", lambda: go(url=url("127.0.0.1", "a?next")), 2),
                ("a page with two", lambda: go(url=url("127.0.0.1", "ab")), 3),
                ("one of them removed", lambda: run("document.querySelector('iframe').remove()"), 2),
                ("one added", lambda: run("document.body.append(document.querySelector('iframe').cloneNode())"), 3),
                ("a frame in the frame", lambda: go(url=url("127.0.0.1", "a/b")), 3),
                ("the origins swapped", lambda: go(url=url("localhost", "a")), 2),
                ("back", lambda: go(history="back"), 3),
                ("reload", lambda: server.call("reload", {"tab_id": "tab-1"}), 3)):
            moved = move()
            if moved is not None and moved.is_error:
                raise RuntimeError("%s: %s" % (name, moved.short(160)))
            # At once first: what the frame of the page before holds for a
            # while is lost once it goes.
            for later in (0.5, 2.5) if option in PROCESS_WIDE and name != "at once" else (0.5,):
                time.sleep(later)
                got = read(server, "tab-1", "all(%s)" % json.dumps("(async () => (%s))()" % expression))
                if got != [value] * count:
                    failed.append("%s, %s s later: read %s, wanted %d times %r" % (name, later, json.dumps(got), count, value))
    finally:
        server.call("emulate", {"tab_id": "tab-1", "reset": True})
    return failed


def rate(server, browser, site, profile):
    """The `rate` cell: how long a download and an upload take under
    `profile`. A busy machine makes one longer: it is timed again."""
    latency, ways = RATES[profile]
    server.call("navigate", {"tab_id": "tab-1", "url": site.url("/basic.html")})
    emulate(server, "tab-1", {"network_throttling": profile})
    failed = []
    try:
        for way, (speed, second) in ways.items():
            size = int(SENT * speed)
            asked = ("'/bytes?n=%d'" if way == "download" else "'/sent', {method: 'POST', body: 'x'.repeat(%d)}") % size
            code = ("(async () => { const t = performance.now(); await (await fetch(%s)).text(); "
                    "return performance.now() - t; })()" % asked)
            wanted = latency + 1000 * (SENT if browser == "chrome" else size // second)
            took = []
            while len(took) < 3 and not (took and took[-1] < wanted + MARGIN):
                time.sleep(1.1)  # what the second before sent counts on Firefox
                took.append(read(server, "tab-1", code))
            if abs(took[-1] - wanted) >= MARGIN:
                failed.append("%s of %d bytes took %s ms, wanted %d" % (way, size, [round(ms) for ms in took], wanted))
    finally:
        server.call("emulate", {"tab_id": "tab-1", "reset": True})
    return failed


# What asks for some bytes as it loads (`/asks?N`), in a frame of another origin
# (`/holds?N`), or for none (`/next`).
ASKS = "<script>const stop = new AbortController(); onload = () => { fetch('/bytes?%s', { signal: stop.signal }).then(r => r.text()).catch(() => 0) }</script>"
LEFT = ["navigate-same", "navigate-other", "link-same", "link-other", "script-same", "script-other", "frame", "request"]
# The bytes under way, and how long they are given to get so: a page left at
# once, and one whose request would take 5 s more.
UNDER_WAY = ((200, 0), (1_000_000, 1))
# What a page, and a request of it, may take then (ms), of a latency of 562.
LOADS, ANSWERS = 1700, 1100


def loading_pages():
    """The server of `ASKS`."""
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *args):
            pass

        def do_GET(self):
            path, _, size = self.path.partition("?")
            other = "http://localhost:%d" % self.server.server_port
            page = "x" * int(size) if path == "/bytes" else "<!doctype html><link rel=icon href=data:,><h1>%s</h1>%s" % (
                path[1:], {"/asks": ASKS % size, "/holds": "<iframe src='%s/asks?%s'></iframe>" % (other, size)}.get(path, ""))
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(page)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            try:
                self.wfile.write(page.encode())
            except OSError:
                pass  # The request is given up.

    class Quiet(ThreadingHTTPServer):
        daemon_threads = True

        def handle_error(self, *args):
            pass

    httpd = Quiet(("127.0.0.1", 0), Handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd


def left(server, pages, cell):
    """The `left` cell: how long what comes after it takes."""
    way, _, origin = cell.partition("-")
    own = "http://127.0.0.1:%d" % pages.server_port
    after = own.replace("127.0.0.1", "localhost" if origin == "other" else "127.0.0.1") + "/next"
    run = lambda code: server.call("evaluate_js", {"tab_id": "tab-1", "expression": code})
    failed = []
    for size, wait in UNDER_WAY:
        server.call("navigate", {"tab_id": "tab-1", "url": own + "/next"})
        emulate(server, "tab-1", {"network_throttling": "fast-3g"})
        try:
            page = "holds" if way == "frame" else "asks"
            server.call("navigate", {"tab_id": "tab-1", "url": "%s/%s?%d" % (own, page, size)})
            run("document.body.insertAdjacentHTML('beforeend', '<a id=go href=\"%s\">go</a>')" % after)
            time.sleep(wait)
            started = time.time()
            if way == "navigate":
                server.call("navigate", {"tab_id": "tab-1", "url": after})
            elif way == "link":
                server.call("click_element", {"tab_id": "tab-1", "selector": "#go"})
            else:
                run({"script": "setTimeout(() => { location.href = '%s' }); 1" % after,
                     "frame": "document.querySelector('iframe').remove()", "request": "stop.abort()"}[way])
            if way not in ("frame", "request"):
                shown = server.call("wait_for", {"tab_id": "tab-1", "text": "next", "timeout_ms": 10000})
                took = 1000 * (time.time() - started)
                if shown.is_error or took > LOADS:
                    failed.append("%d bytes under way: the next page took %d ms" % (size, took))
            started = time.time()
            asked = server.call("evaluate_js", {"tab_id": "tab-1", "timeout_ms": 10000,
                                                "expression": "(await (await fetch('/bytes?20')).text()).length"})
            took = 1000 * (time.time() - started)
            if asked.is_error or took > ANSWERS:
                failed.append("%d bytes under way: a request then took %d ms" % (size, took))
        finally:
            server.call("emulate", {"tab_id": "tab-1", "reset": True})
    return failed


# What Chrome alone emulates: given, read, and the value read then.
CHROME_ONLY = {
    "touch": ({"mobile": True}, "matchMedia('(pointer: coarse)').matches", True),
    "forced-colors": ({"forced_colors": True}, "matchMedia('(forced-colors: active)').matches", True),
}
# Each tool that reads the page or acts on it, and what it is called with.
TOOLS = {
    "snapshot": {}, "find_in_snapshot": {"text": "a"}, "inspect_dom": {"query": "h1"}, "get_css_styles": {"selector": "h1"},
    "capture_screenshot": {"full_page": True}, "record_video": {"action": "start"}, "audit_page": {}, "get_issues": {},
    "get_console_logs": {}, "search_scripts": {"query": "x"}, "cookies": {"action": "get"}, "web_storage": {"action": "get"},
    "hover": {"selector": "h1"}, "click_element": {"selector": "h1"}, "press_key": {"key": "a"}, "scroll": {"y": 10},
    "get_performance_metrics": {"collect_garbage": True}, "profile_page_performance": {"duration_ms": 500, "insights": True},
    "mock_route": {"url_pattern": "*/nothing", "abort": True}, "remove_route": {}, "save_pdf": {},
}


def tools(server, browser, site, tool):
    """The `tools` cell: what the tab, given every option but the network's, reads after `tool`."""
    given, asked = {}, {}
    for option, (args, _, expression, value, _) in OPTIONS.items():
        if option not in ("network", "viewport"):
            given.update(args)
            asked[option] = (expression, value)
    for option, (args, expression, value) in CHROME_ONLY.items() if browser == "chrome" else ():
        given.update(args)
        asked[option] = (expression, value)
    if browser == "firefox":  # It prints light (README).
        asked["color-scheme"] = (asked["color-scheme"][0], "light")
    server.call("navigate", {"tab_id": "tab-1", "url": site.url("/basic.html")})
    emulate(server, "tab-1", given)
    failed = []
    try:
        for name, calls in (("one call", 1), ("three at once", 3)):
            at_once(server, [(tool, dict(TOOLS[tool], tab_id="tab-1"))] * calls)
            for option, (expression, value) in asked.items():
                got = read(server, "tab-1", expression)
                if got != value:
                    failed.append("%s after %s: read %r, wanted %r" % (option, name, got, value))
    finally:
        if tool == "record_video":
            server.call(tool, {"action": "stop", "tab_id": "tab-1"})
        server.call("emulate", {"tab_id": "tab-1", "reset": True})
    return failed


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="an option, or option:relation")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser, "--tool-groups", "all"]
    command += [] if args.visible else ["--headless"]
    only_option, _, only_relation = (args.only or "").partition(":")
    site, pages, loading = Site(), framed_pages(), loading_pages()
    server = Server(command, timeout=120)
    failures = count = 0

    def report(name, run):
        try:
            failed = run()
        except Exception as error:  # a cell that cannot run is a failure
            failed = [str(error)[:220]]
        print("%s %-27s %s" % ("FAIL" if failed else "PASS", name, "; ".join(failed)), flush=True)
        return bool(failed)

    try:
        server.call("navigate", {"url": site.url("/tabs.html")})  # the session's tab-1
        for option in OPTIONS:
            if only_option and only_option != option:
                continue
            for relation in ("other-origin", "popup", "moves") + (("frames",) if option in FRAMED else ()):
                if only_relation and only_relation != relation:
                    continue
                count += 1
                name = "%s:%s" % (option, relation)
                gap = GAPS.get((args.browser, option, relation))
                if gap:
                    print("SKIP %-27s %s" % (name, gap), flush=True)
                    continue
                failures += report(name, lambda: moves(server, site, option) if relation == "moves"
                                   else frames(server, pages, option) if relation == "frames"
                                   else cell(server, site, option, relation))
        for profile in RATES:
            if only_option and (only_option, only_relation or profile) != ("rate", profile):
                continue
            count += 1
            failures += report("rate:" + profile, lambda: rate(server, args.browser, site, profile))
        for name in LEFT:
            if only_option and (only_option, only_relation or name) != ("left", name):
                continue
            count += 1
            failures += report("left:" + name, lambda: left(server, loading, name))
        for name in TOOLS:
            if only_option and (only_option, only_relation or name) != ("tools", name):
                continue
            count += 1
            gap = GAPS.get((args.browser, name, "tools"))
            if gap:
                print("SKIP %-27s %s" % ("tools:" + name, gap), flush=True)
                continue
            failures += report("tools:" + name, lambda: tools(server, args.browser, site, name))
    finally:
        server.close()
        site.stop()
    print("Emulate matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
