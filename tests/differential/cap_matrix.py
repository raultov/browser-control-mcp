"""What a full log says and keeps, on one browser.

The server keeps what a tab tells in logs with a limit each: 1000 console
messages, 1000 requests of each of 3 navigations, 500 frames of each of 100
WebSockets, 200 issues, 1000 protocol events, 2000 scripts and 100 downloads.
Past it the oldest went, and no reply said so: the list read as all there was
(#468), and what is read from a log failed as the entry it needs was gone: a
page's HTTP status on Firefox (#469), an issue's elements (#467), a page's
errors, which `audit_page` passed, the frames of a socket in use.

Each cell fills a log past its limit in a tab of its own, and asks what an
agent does: the reply must say how many entries it left out (and say nothing
once a `clear` told it, or of a page that left none), and what is in use, or
matters most, must still be there.

Usage (from the repository root):
    python3 -I tests/differential/cap_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only part of a cell's name]
Exits 1 when a cell fails.
"""

import argparse
import json
import os
import re
import sys
import time
from urllib.parse import urlencode

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path[:0] = [HERE, os.path.join(ROOT, "tests", "compare")]

from isolation_matrix import Theirs  # noqa: E402
from mcp_client import Server  # noqa: E402
import siteserver  # noqa: E402
import ws_server  # noqa: E402

ICON = "<link rel=icon href='data:,'>"
ERRORS = "errors-in-console"


class Cell:
    """A tab of its own, at a page of `html`, for one cell."""

    def __init__(self, server, site, ws, options):
        self.server, self.site, self.ws, self.options = server, site, ws, options
        self.tab = json.loads(self.call("open_tab", url=self.page("start")))["tab_id"]

    def page(self, html, other=False, **more):
        """The URL of a page of `html`, on the site or on another one."""
        path = "/page?" + urlencode({"html": "<title>t</title>%s%s" % (ICON, html), **more})
        return self.site.other_origin(path) if other else self.site.url(path)

    def call(self, tool, **args):
        if hasattr(self, "tab"):
            args["tab_id"] = self.tab
        reply = self.server.call(tool, args)
        if reply.is_error:
            raise RuntimeError("%s: %s" % (tool, reply.short(200)))
        return reply.text

    def run(self, code):
        return json.loads(self.call("evaluate_js", expression=code, timeout_ms=30000))["value"]

    def until(self, tool, seen, **args):
        """The reply of `tool` once it has `seen`, as events are read apart."""
        deadline = time.monotonic() + 10
        while True:
            text = self.call(tool, **args)
            if re.search(seen, text) or time.monotonic() > deadline:
                return text
            time.sleep(0.1)


def says(text, *wanted, no=()):
    """What is wrong with `text`: what it lacks of `wanted`, or has of `no`."""
    lacks = [w for w in wanted if not re.search(w, text)]
    has = [n for n in no if re.search(n, text)]
    if lacks or has:
        return "lacks %s, has %s: ...%s" % (lacks, has, text[-300:].replace("\n", " | "))
    return None


def left_out(count, what):
    return r"\b%s older %s\(s\) were left out" % (count, what)


NOTHING = "left out"


def first(*problems):
    """The first of `problems` that is one."""
    return next((problem for problem in problems if problem), None)


def logs(cell, level, count, name):
    cell.run("for (let n = 1; n <= %d; n++) console.%s('%s ' + n); 1" % (count, level, name))
    return cell.until("get_console_logs", r"%s %d\b" % (name, count))


def console_errors(cell):
    """A page that logs without end keeps its errors: audit_page sees them."""
    cell.run("console.error('oops'); 1")
    listed = logs(cell, "log", 1100, "line")
    errors = cell.call("get_console_logs", level_filter="error")
    warnings = cell.call("get_console_logs", level_filter="warning", clear=True)
    audit = cell.call("audit_page", categories=["best_practices"])
    return first(
        says(listed, left_out(101, "message")),
        says(errors, r"\[error\] oops", no=[NOTHING]),
        says(warnings, no=[NOTHING]),
        says(cell.call("get_console_logs", limit=1), left_out(101, "message")),
        says(audit, '"id": "%s"' % ERRORS, '"count": 1'),
    )


def console_newest(cell):
    """Past half of it, errors go too: the newest message is always there."""
    logs(cell, "error", 1100, "bad")
    listed = logs(cell, "log", 1, "after")
    audit = cell.call("audit_page", categories=["best_practices"])
    return first(
        says(listed, left_out(101, "message"), r"\[log\] after 1"),
        says(audit, '"id": "%s"' % ERRORS, '"count": 1100'),
    )


def console_clear(cell):
    """A clear tells it once, in the details too; another site's is not told."""
    logs(cell, "log", 1005, "line")
    details = json.loads(cell.call("get_console_logs", include_details=True, limit=1))
    cell.call("get_console_logs", clear=True, limit=1000)
    cleared = cell.call("get_console_logs")
    logs(cell, "log", 1005, "again")
    cell.call("navigate", url=cell.page("<script>console.log('new site')</script>", other=True))
    moved = cell.until("get_console_logs", "new site")
    return first(
        says(json.dumps(details.get("notes")), left_out(5, "message")),
        says(cleared, no=[NOTHING]),
        says(moved, "new site", no=[NOTHING]),
    )


ASK = "for (let n = 1; n <= %d; n++) { const x = new XMLHttpRequest(); x.open('GET', '/api/echo?%s=' + n, false); x.send() }"


def requests_page(cell):
    """A page that makes 1100 requests, then the next one."""
    cell.call("navigate", url=cell.page("<script>%s</script>" % (ASK % (1100, "n"))))
    here = cell.until("get_network_logs", r"n=1100 => 200", current_navigation_only=True)
    details = json.loads(cell.call("get_network_logs", include_details=True, url_filter="nowhere"))
    cell.call("navigate", url=cell.page("next"))
    shown = cell.call("get_network_logs", current_navigation_only=True)
    every = cell.call("get_network_logs", url_filter="n=1100", clear=True)
    cleared = cell.call("get_network_logs")
    sockets = cell.call("get_network_logs", type_filter="websocket")
    # Chrome's log has the next page's own request among them until it comes.
    count, later = left_out(101, "request"), left_out("10[12]", "request")
    return first(
        says(here, count),
        says(json.dumps(details.get("notes")), count),
        says(shown, no=[NOTHING]),
        says(every, later),
        says(cleared, no=[NOTHING]),
        says(sockets, no=[NOTHING]),
    )


def requests_status(cell):
    """The HTTP status of a page that makes 1100 requests before its load (#469)."""
    problems = []
    for status in (200, 404):
        url = cell.page("<script>%s</script>" % (ASK % (1100, "s")), status=status)
        for tool, args in (("navigate", {"url": url}), ("reload", {})):
            reply = cell.call(tool, **args)
            notes = ["the server answered HTTP 404"] if status == 404 else []
            problems.append(says(reply, '"status": %d' % status, *notes))
    return first(*problems)


SOCKET = """await new Promise((done, failed) => { const w = window[%(name)r] = new WebSocket('ws://127.0.0.1:%(port)d/%(name)s');
  let n = 0; w.onerror = () => failed(new Error('socket')); w.onopen = () => w.send('%(name)s-1');
  w.onmessage = () => { if (++n < %(count)d) return w.send('%(name)s-' + (n + 1)); if (%(close)s) w.close(); else done(n); };
  w.onclose = () => done(n); })"""


def socket(cell, name, count, close=True):
    made = {"name": name, "port": cell.ws, "count": count, "close": "true" if close else "false"}
    cell.run(SOCKET % made)


def frames(cell):
    """A socket of 502 frames, and one of 500, by its own URL (#468)."""
    socket(cell, "whole", 250)
    socket(cell, "long", 251)
    args = {"type_filter": "websocket"}
    both = cell.until("get_network_logs", r"closed ws://[^ ]*/long", **args)
    of = lambda name, **more: cell.call("get_network_logs", url_filter="/" + name, **args, **more)
    details = json.loads(of("long", include_details=True))
    sent = of("long", ws_direction_filter="sent", clear=True)
    after = cell.call("get_network_logs", **args)
    count = left_out(2, r"WebSocket frame\(s\) of [^ ]+").replace(r"\(s\) were", " were")
    return first(
        says(both, count, r"\blong-251\b"),
        says(json.dumps(details.get("notes")), count),
        says(of("whole"), r"\bwhole-1\b", no=[NOTHING]),
        says(sent, count),
        says(after, r"\blong-251\b", no=[NOTHING]),
    )


# 5 at once: Chrome makes one of more wait, for seconds.
OTHERS = """for (let n = 0; n < %d; n += 5) await Promise.all(Array.from({length: 5}, () => new Promise(done => {
  const w = new WebSocket('ws://127.0.0.1:%d/other'); w.onopen = () => w.close(); w.onclose = done; }))); 1"""


def socket_in_use(cell):
    """A socket open since before 105 others that ended still tells its frames."""
    socket(cell, "used", 1, close=False)
    cell.run(OTHERS % (105, cell.ws))
    cell.run("window.used.send('used-late'); 1")
    text = cell.until("get_network_logs", "used-late", type_filter="websocket")
    return says(text, r"sent ws://[^ ]*/used [^\n]*: used-late", left_out(6, "WebSocket connection"))


def sockets_of_a_page(cell):
    """Those an earlier page left out are not the next one's, and a clear of that one
    alone leaves them to be told."""
    cell.run(OTHERS % (105, cell.ws))
    cell.until("get_network_logs", left_out(5, "WebSocket connection"), type_filter="websocket")
    cell.call("navigate", url=cell.page("next"))
    shown = cell.call("get_network_logs", type_filter="websocket", current_navigation_only=True, clear=True)
    every = cell.call("get_network_logs", type_filter="websocket", clear=True)
    return first(
        says(shown, no=[NOTHING]),
        says(every, left_out(5, "WebSocket connection")),
        says(cell.call("get_network_logs"), no=[NOTHING]),
    )


LABEL = "<label id=lost for=nothing>x</label>"
# Chrome tells the label of a page without fields when it has a frame.
FRAME = "<iframe src='/second.html'></iframe>"
ISSUE = r"A <label for> names no element[^\n]*"


def issues(cell, wanted):
    return cell.until("get_issues", wanted)


def issues_reloaded(cell):
    """An issue's element is named however many times its page was loaded (#467)."""
    cell.call("navigate", url=cell.page(LABEL + FRAME))
    for load in range(2, 14):
        text = issues(cell, ISSUE + (r" \[x%d\]" % (load - 1) if load > 2 else ""))
        cell.call("reload")
    text = issues(cell, ISSUE + r" \[x13\]")
    gone = says(text, ISSUE + r" \[x13\]\n +elements: #lost \[ref=e\d+\]")
    return first(gone, back_to_it(lambda tool, **args: cell.call(tool, **args), cell.page("clean" + FRAME), 13))


def back_to_it(call, clean, count):
    """A page left for `clean` has its element again once gone back to, and its
    `count` reports, though Chrome sends them again."""
    call("navigate", url=clean)
    away = call("get_issues")
    call("navigate", history="back")
    time.sleep(0.5)
    times = r" \[x%d\]" % count if count > 1 else ""
    return first(
        says(away, ISSUE, no=["elements:"]),
        says(call("get_issues"), ISSUE + times + r"\n +elements: #lost \[ref=e\d+\]"),
    )


def issues_of_another_site(cell):
    """So has one that the tab goes back to from another site, whose own go with it."""
    page = cell.page(LABEL + FRAME)
    cell.call("navigate", url=page)
    issues(cell, r"elements: #lost")
    cell.call("navigate", url=page.replace("127.0.0.1", "localhost"))
    issues(cell, r"elements: #lost")
    cell.call("navigate", history="back")
    return says(issues(cell, r"elements: #lost"), r"^1 issue", ISSUE + r"\n +elements: #lost \[ref=e\d+\]")


def issues_gone_back_to(cell):
    """A page of 15 elements that the tab goes back to from one of 40 has more than it names."""
    labels = lambda count: "".join("<label id=l%d for=nothing>x</label>" % n for n in range(1, count + 1))
    for count, reported in (15, 15), (40, 55):
        cell.call("navigate", url=cell.page(labels(count) + FRAME))
        issues(cell, ISSUE + r" \[x%d\]" % reported)
        time.sleep(0.5)
    cell.call("navigate", history="back")
    time.sleep(0.5)
    named = r"\n +elements: (#l\d+ \[ref=e\d+\], ){10}and more"
    return says(cell.call("get_issues"), ISSUE + r" \[x55\]" + named)


def issues_of_its_response(cell):
    """A page come to from another site has the one of the cookie that it sets itself."""
    cell.call("navigate", url=cell.page("other", other=True))
    cell.call("navigate", url=cell.page("x", cookie="bad=1; SameSite=None"))
    return says(issues(cell, r"\[CookieIssue\]"), r"\[CookieIssue\][^\n]*\bbad\b")


def issues_attached(cell):
    """So has one that was open before the server connected to its browser."""
    theirs = Theirs(cell.options)
    try:
        before = theirs.attach()
        before.open(cell.page(LABEL + FRAME))
        before.close()
        on = theirs.attach()
        tabs = json.loads(on.call("list_tabs"))["tabs"]
        tab = next(tab["tab_id"] for tab in tabs if "lost" in tab["url"])
        call = lambda tool, **args: on.call(tool, tab_id=tab, **args)
        try:
            return first(
                says(call("get_issues"), ISSUE + r"\n +elements: #lost \[ref=e\d+\]"),
                back_to_it(call, cell.page("clean" + FRAME), 1),
            )
        finally:
            on.close()
    finally:
        theirs.close()


def issues_full(cell):
    """205 issues, one for each request that another origin refuses."""
    refused = cell.site.other_origin("/api/echo?n=")
    cell.run("for (let n = 1; n <= 205; n++) await fetch('%s' + n).catch(() => 0); 1" % refused)
    text = cell.until("get_issues", r"\[CorsIssue\][^\n]*n=205\b")
    cell.call("get_issues", clear=True)
    what = "issue" if cell.server.browser == "chrome" else "report"
    return first(
        says(text, r"\[CorsIssue\][^\n]*n=205\b", left_out(r"\d+", what), no=[r"\?n=1\b"]),
        says(cell.call("get_issues"), no=[NOTHING]),
    )


NAMELESS = r"has neither an id nor a name[^\n]*"


def issues_drawn_anew(cell):
    """A field the page draws anew is named, and not those it took out."""
    cell.call("navigate", url=cell.page("<div id=app><input class=f1></div>" + FRAME))
    issues(cell, NAMELESS)
    cell.run("""for (let n = 2; n <= 14; n++) { app.innerHTML = `<p><input class=f${n}></p>`;
        await new Promise(r => setTimeout(r, 300)); } 1""")
    text = issues(cell, NAMELESS + r" \[x14\]")
    return says(text, NAMELESS + r" \[x14\]\n +elements: #app > p > input \[ref=e\d+\]$")


def issues_of_a_frame(cell):
    """So is that of an iframe the page loads anew."""
    inner = cell.page(LABEL + "<input id=i>")
    cell.call("navigate", url=cell.page("<iframe id=f src='%s'></iframe>" % inner))
    for load in range(2, 14):
        issues(cell, ISSUE + (r" \[x%d\]" % (load - 1) if load > 2 else ""))
        cell.run("await new Promise(r => { f.onload = r; f.contentWindow.location.reload() }); 1")
    text = issues(cell, ISSUE + r" \[x13\]")
    return says(text, ISSUE + r" \[x13\]\n +elements: #f >>> #lost \[ref=e\d+\]")


def issues_of_another_origin(cell):
    """One that a frame of another origin draws anew is told by its tag, whatever names its scripts take."""
    other = siteserver.Site()
    try:
        draws = """<div id=app></div><script>const Map = 1, Object = 2, String = 3, Symbol = 4, WeakRef = 5;
            (async () => { for (let n = 1; n <= 14; n++) { app.innerHTML = `<p><input class=f${n}></p>`;
                await new Promise(r => setTimeout(r, 300)); } })()</script>"""
        inner = cell.page(draws).replace(cell.site.url(""), other.url(""))
        cell.call("navigate", url=cell.page("<iframe src='%s'></iframe>" % inner))
        text = issues(cell, NAMELESS + r" \[x14\]")
    finally:
        other.stop()
    return says(text, NAMELESS + r' \[x14\]\n +elements: <input class="f14">$')


def issues_of_a_process(cell):
    """The page after a crash, whose process gives its nodes the same ids."""
    cell.call("navigate", url=cell.page(LABEL + FRAME))
    issues(cell, ISSUE)
    cell.server.call("navigate", {"url": "chrome://crash", "tab_id": cell.tab})
    deadline = time.monotonic() + 10
    while "crashed" not in cell.server.call("evaluate_js", {"expression": "1", "tab_id": cell.tab}).text:
        if time.monotonic() > deadline:
            return "the page did not crash"
        time.sleep(0.05)
    # So many that one has the label's.
    cell.call("navigate", url=cell.page("<input class=field>" * 12 + FRAME))
    text = issues(cell, NAMELESS + r" \[x12\]")
    named = NAMELESS + r" \[x12\]\n +elements: html > body > input:nth-of-type\(1\) \["
    return says(text, named, no=[ISSUE + r"\n +elements:"])


def issues_counted(cell):
    """100 elements are reported twice: counted once, and 10 named of each load."""
    labels = "".join("<label id=l%d for=nothing>x</label>" % n for n in range(1, 101))
    cell.call("navigate", url=cell.page(labels + FRAME))
    one = issues(cell, ISSUE + r" \[x100\]")
    time.sleep(0.5)
    one = cell.call("get_issues")
    cell.call("reload")
    issues(cell, ISSUE + r" \[x200\]")
    time.sleep(0.5)
    named = r"\n +elements: #l1 \[ref=e\d+\], .*#l10 \[ref=e\d+\], and more"
    return first(says(one, ISSUE + r" \[x100\]" + named), says(cell.call("get_issues"), ISSUE + r" \[x200\]" + named))


def events(cell):
    """The protocol events of a module the agent enabled."""
    if cell.server.browser == "chrome":
        cell.call("send_cdp_command", method="Runtime.enable", params={})
        method = "Runtime.consoleAPICalled"
    else:
        cell.call("send_bidi_command", method="session.subscribe", params={"events": ["log.entryAdded"]})
        method = "log.entryAdded"
    cell.run("for (let n = 1; n <= 1100; n++) console.log('event ' + n); 1")
    text = cell.until("get_custom_events", "event 1100", filter_method=method, limit=1)
    cell.call("get_custom_events", clear=True, limit=1)
    after = cell.call("get_custom_events", limit=1)
    return first(says(text, "event 1100", left_out(r"\d\d+", "event")), says(after, no=[NOTHING]))


def scripts(cell):
    """A page that runs code without end: its own script is still searched."""
    cell.call("navigate", url=cell.page("<script>function kept() { return 'kept here' }</script>"))
    cell.run("""const s = document.createElement('script'); document.body.append(s);
        for (let n = 0; n < 2100; n++) new Function('return ' + n)(); 1""")
    time.sleep(1)
    found = cell.call("search_scripts", query="kept here")
    notes = [left_out(r"\d+", "script")] if cell.server.browser == "chrome" else []
    debug = json.loads(cell.call("search_scripts", query="debug"))
    return first(says(found, '"linePreview"', "kept here", *notes), says(json.dumps(debug.get("notes")), *notes))


def downloads(cell):
    """102 files: the list says that it left 2 out."""
    cell.run("""for (let n = 0; n < 102; n++) { const f = document.createElement('iframe'); f.src = '/download?' + n;
        document.body.append(f); await new Promise(r => setTimeout(r, 10)); } 1""")
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        listed = json.loads(cell.server.call("list_downloads", {}).text)
        if listed.get("notes") and all(d["state"] != "in_progress" for d in listed["downloads"]):
            break
        time.sleep(0.3)
    return first(
        says(json.dumps(listed.get("notes")), left_out(2, "download")),
        None if len(listed["downloads"]) == 100 else "%d listed" % len(listed["downloads"]),
    )


CELLS = {
    "console/errors": console_errors,
    "console/newest": console_newest,
    "console/clear": console_clear,
    "requests/page": requests_page,
    "requests/status": requests_status,
    "sockets/frames": frames,
    "sockets/in use": socket_in_use,
    "sockets/of a page": sockets_of_a_page,
    "issues/full": issues_full,
    "issues/reloaded": issues_reloaded,
    "issues/gone back to": issues_gone_back_to,
    "issues/of another site": issues_of_another_site,
    "issues/of its response": issues_of_its_response,
    "issues/attached": issues_attached,
    "issues/drawn anew": issues_drawn_anew,
    "issues/of a frame": issues_of_a_frame,
    "issues/of another origin": issues_of_another_origin,
    "issues/of a process": issues_of_a_process,
    "issues/counted": issues_counted,
    "events": events,
    "scripts": scripts,
    "downloads": downloads,
}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", default="", help="part of a cell's name")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser, "--tool-groups", "all"] + ([] if args.visible else ["--headless"])
    siteserver.Handler.disable_nagle_algorithm = True
    site, ws = siteserver.Site(), ws_server.start()
    server = Server(command, timeout=120)
    server.browser = args.browser
    failures = count = 0
    try:
        for name, run in CELLS.items():
            # Firefox has no Issues panel: it gives no elements.
            elements = name.startswith("issues/") and name not in ("issues/full", "issues/of its response")
            if args.only not in name or (args.browser == "firefox" and elements):
                continue
            count += 1
            started, cell = time.monotonic(), None
            try:
                cell = Cell(server, site, ws, args)
                problem = run(cell)
            except Exception as error:  # a cell that cannot run is a failure
                problem = "%s: %s" % (type(error).__name__, str(error)[:300])
            if cell:
                server.call("close_tab", {"tab_id": cell.tab})
            failures += bool(problem)
            took = time.monotonic() - started
            print("%s %-22s %4.1f s  %s" % ("FAIL" if problem else "PASS", name, took, problem or ""), flush=True)
    finally:
        server.close()
        site.stop()
    print("Cap matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures or not count else 0


if __name__ == "__main__":
    sys.exit(main())
