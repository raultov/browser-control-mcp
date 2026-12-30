"""WebSockets in get_network_logs: every owner of a socket against every way
it ends, and the times of its frames, on one browser. Each cell opens one socket (a URL of its own),
ends it, and expects exactly one `closed` or `failed` line for it, as the
server and the page saw it end (eleven reports, #153-#178, were cells of
this table nobody had tried).

Owners: the tab's document, a same-origin iframe, a cross-origin iframe, a
cross-origin iframe inside a same-origin one, a dedicated worker, the
service worker (on Chrome: Firefox lists nothing of its own), a popup.
Causes: the page's `close()`, the server's close frame, the TCP connection
dropped without one, a navigation within the owner's origin and to another
one, a reload, the iframe removed, the worker terminated, the tab navigated
to another page of the site, or to another site (`tab-left`); and sockets that
never open: the handshake refused (403), unanswered, or accepted then
dropped. Two sockets to one URL, one of them closed, must give one line.
Once the tab shows another page, `current_navigation_only` must list nothing
of the socket (#436); but the service worker's goes on under another page of
the site: it has no close line then, and only its frames since are listed.

`times` (#383), for each owner: two frames sent 500 ms apart and a close,
each noted by the page's own clock as it did it, must have those times in
the details, to 50 ms, never going back within the connection, its opening
and its close included (on Firefox a popup's socket may open before the
debugger is attached to it, and then has no opening), and the summary the
time since the page of the tab started. `slow-navigation`: what the old page's socket does while the next
page's answer is awaited, after that page's start (on Chrome it goes on
exchanging frames, on Firefox it is closed), must have no time in the
summary, and the new page's must. `idle`: a socket that opened and said
nothing must be in the details, among the open ones, with the page's own
time of its opening, and keep it once it says something and once it closes.

Left out on purpose: a socket whose server never answers the close frame
(`/mute` of ws_server.py) stays CLOSING in the page, so it is not listed
closed until the connection ends; on Firefox that holds for a terminated
worker's socket too (Chrome drops the worker's connection at once).

Usage (from the repository root):
    python3 -I tests/differential/ws_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only owner[/cause]]
Exits 1 when a cell has no close line, or more than one, a wrong time, or an
entry of a page the tab left among the current ones.
"""

import argparse
import json
import os
import re
import sys
import time
from urllib.parse import quote

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))
sys.path.insert(0, HERE)

from mcp_client import Server  # noqa: E402
from siteserver import Site  # noqa: E402
import ws_server  # noqa: E402

NEVER_OPEN = ["refused", "unanswered", "accepted-then-dropped"]
FRAME_CAUSES = ["close", "server-close", "tcp-cut", "nav-same-origin", "nav-other-origin", "removed"]

OWNERS = {
    "document": ["close", "server-close", "tcp-cut", "nav-same-origin", "nav-other-origin", "reload",
                 "twin-closed", "times", "slow-navigation", "idle"] + NEVER_OPEN,
    "iframe-same-origin": FRAME_CAUSES + ["tab-navigated", "times"] + NEVER_OPEN,
    "iframe-cross-origin": FRAME_CAUSES + ["tab-navigated", "times"] + NEVER_OPEN,
    "iframe-nested": ["close", "server-close", "removed", "tab-navigated", "times"],
    "worker": ["close", "server-close", "tcp-cut", "terminated", "tab-navigated", "times"] + NEVER_OPEN,
    "service-worker": ["close", "server-close", "tcp-cut", "tab-navigated", "tab-left", "times"],
    "popup": ["close", "server-close", "tcp-cut", "nav-same-origin", "nav-other-origin", "times"],
}

# How far a time may be from the page's own clock (ms).
CLOSE_ENOUGH = 50

# The server's path for each cause (see ws_server.py); echo for the others.
PATHS = {"refused": "deny", "unanswered": "drop", "accepted-then-dropped": "acc-close"}

# How a command reaches the socket's owner, from the top document.
POST = {
    "document": "window.sock{call}",
    "iframe-same-origin": "document.getElementById('o').contentWindow.postMessage({msg}, '*')",
    "iframe-cross-origin": "document.getElementById('o').contentWindow.postMessage({msg}, '*')",
    "iframe-nested": "document.getElementById('o').contentWindow.frames[0].postMessage({msg}, '*')",
    "worker": "window.wk.postMessage({msg})",
    "service-worker": "(await navigator.serviceWorker.ready).active.postMessage({msg})",
    "popup": "window.pop.postMessage({msg}, '*')",
}

# Waits for the owner's message `word` (open, closed), from a frame, a popup
# or the worker; one that closed does not open any more.
WAIT = """
await new Promise((resolve, reject) => {
  const done = e => { const word = String(e.data).split(' ')[0]; if (word === %(word)s || word === 'closed') resolve(word); };
  addEventListener('message', done);
  if (window.wk) wk.addEventListener('message', done);
  setTimeout(() => reject(new Error('the socket did not get ' + %(word)s)), 10000);
})"""
# Chrome 158 closes 1 in 20 to 200 popups' sockets before they connect, also
# without the server: such a popup is opened again, at most this many times.
POPUPS = 4


class Cell:
    browser = "chrome"

    def __init__(self, server, site, port, owner, cause):
        self.server, self.site, self.owner, self.cause = server, site, owner, cause
        self.url = "ws://127.0.0.1:%d/%s?cell=%s-%s" % (port, PATHS.get(cause, "echo"), owner, cause)
        self.tab = None

    def js(self, expression, gesture=False):
        reply = self.server.call("evaluate_js", {"expression": expression, "user_gesture": gesture})
        if reply.is_error:
            raise RuntimeError("evaluate_js: " + reply.text.strip()[:200])
        return reply.text

    def owner_page(self, origin):
        base = self.site.url if origin == "same" else self.site.other_origin
        return base("/wsowner.html?u=" + quote(self.url, safe=""))

    def setup(self):
        """The script that makes the owner open the socket."""
        if self.owner == "document":
            twin = "window.sock2 = new WebSocket(%s);" % json.dumps(self.url) if self.cause == "twin-closed" else ""
            return ("window.sock = new WebSocket(%s); %s"
                    "sock.onopen = () => { sock.send('hi'); postMessage('open', '*') };"
                    "sock.onclose = () => postMessage('closed', '*');" % (json.dumps(self.url), twin))
        if self.owner == "worker":
            return "window.wk = new Worker('/wsworker.js?u=' + encodeURIComponent(%s));" % json.dumps(self.url)
        if self.owner == "service-worker":
            return ("window.wk = navigator.serviceWorker;"
                    "wk.register('/wsworker.js?u=' + encodeURIComponent(%s));" % json.dumps(self.url))
        if self.owner == "popup":
            return "window.pop = window.open(%s);" % json.dumps(self.owner_page("same"))
        src = {
            "iframe-same-origin": self.owner_page("same"),
            "iframe-cross-origin": self.owner_page("other"),
            "iframe-nested": self.site.url("/wsowner.html?child=" + quote(self.owner_page("other"), safe="")),
        }[self.owner]
        return "const f = document.createElement('iframe'); f.id = 'o'; f.src = %s; document.body.append(f);" % json.dumps(src)

    def open(self):
        self.server.call("navigate", {"url": self.site.url("/basic.html")})
        word = "closed" if self.cause in NEVER_OPEN else "open"
        for left in reversed(range(POPUPS if self.owner == "popup" and self.browser == "chrome" else 1)):
            # A popup needs a user's gesture past the popup blocker.
            got = json.loads(self.js(self.setup() + WAIT % {"word": json.dumps(word)}, gesture=self.owner == "popup"))["value"]
            if self.owner == "popup":
                tabs = json.loads(self.server.call("list_tabs", {}).text)["tabs"]
                self.tab = next(t["tab_id"] for t in tabs if "wsowner" in t["url"])
            if got == word:
                break
            if not left:
                raise RuntimeError("the socket got %s, not %s" % (got, word))
            self.close_popup()
        time.sleep(0.5)

    def end(self):
        message = {"close": "close", "server-close": "send:bye", "tcp-cut": "send:cut"}.get(self.cause)
        if self.cause in NEVER_OPEN:
            return
        if message is not None:
            self.command(message)
        elif self.cause == "twin-closed":
            self.js("sock.close(); 1")
        elif self.cause == "reload":
            self.server.call("reload", {})
        elif self.cause in ("tab-navigated", "tab-left"):
            to = self.site.url("/second.html") if self.cause == "tab-navigated" else self.site.other_origin("/basic.html")
            self.server.call("navigate", {"url": to})
        elif self.owner in ("document", "popup"):
            target = self.site.url("/second.html") if self.cause == "nav-same-origin" else self.site.other_origin("/basic.html")
            self.server.call("navigate", {"url": target, **({"tab_id": self.tab} if self.tab else {})})
        elif self.cause == "terminated":
            self.js("wk.terminate(); 1")
        elif self.cause == "removed":
            self.js("document.getElementById('o').remove(); 1")
        else:
            same = self.site.url if self.owner == "iframe-same-origin" else self.site.other_origin
            other = self.site.other_origin if self.owner == "iframe-same-origin" else self.site.url
            target = (same if self.cause == "nav-same-origin" else other)("/basic.html")
            self.js("document.getElementById('o').src = %s; 1" % json.dumps(target))

    def command(self, message):
        post = POST[self.owner]
        if self.owner == "document":
            call = ".close()" if message == "close" else ".send(%s)" % json.dumps(message[5:])
            self.js(post.format(call=call) + "; 1")
        else:
            self.js(post.format(msg=json.dumps(message)) + "; 1")

    def logs(self, **filters):
        args = {"type_filter": "websocket", **({"tab_id": self.tab} if self.tab else {}), **filters}
        return self.server.call("get_network_logs", args).text

    def current(self):
        """The lines of the socket that `current_navigation_only` lists."""
        return [line for line in self.logs(current_navigation_only=True).splitlines() if self.url in line]

    def page_left(self):
        """Whether the cell's cause had the tab show another page."""
        navigated = self.owner in ("document", "popup") and self.cause.startswith("nav-")
        return navigated or self.cause in ("reload", "tab-navigated", "tab-left")

    def goes_on(self):
        """What is wrong with the service worker's socket once the tab shows
        another page of the site, if anything is."""
        self.end()
        self.command("send:since")
        time.sleep(0.5)
        lines = [line.split(" ", 1)[1] for line in self.logs().splitlines() if self.url in line]
        kinds = [(line.split(" ")[0], line.rsplit(" ", 1)[1]) for line in lines]
        if kinds != [("sent", "hi"), ("received", "hi"), ("sent", "since"), ("received", "since")]:
            return "listed: %s" % lines
        since = [line.rsplit(" ", 1)[1] for line in self.current()]
        return None if since == ["since", "since"] else "with current_navigation_only: %s" % self.current()

    def closes(self):
        """The close lines of the cell's socket, once one came (at most 8 s)
        and another second passed for a second one."""
        pattern = re.compile(r"^\S+ (closed|failed) %s(:.*)?$" % re.escape(self.url), re.M)
        for _ in range(16):
            if pattern.search(self.logs()):
                time.sleep(1)
                break
            time.sleep(0.5)
        return [m.group(0) for m in pattern.finditer(self.logs())]

    def details(self):
        """The one connection of the cell: its fields and its frames."""
        args = {"include_details": True, "url_filter": self.url, "type_filter": "websocket",
                **({"tab_id": self.tab} if self.tab else {})}
        logs = json.loads(self.server.call("get_network_logs", args).text)
        ended, still = logs.get("websocket_closes", {}), logs.get("websocket_open", {})
        (id, frames), = logs["websocket_frames"].items()
        return (ended | still)[id], frames

    def times(self):
        """What is wrong with the times of two frames and a close, if
        anything is."""
        document = self.owner == "document"
        say = "sock.%s; at.push(performance.timeOrigin + performance.now());" if document else \
            POST[self.owner] + "; at.push(performance.timeOrigin + performance.now());"
        send = [say % ("send('%s')" % text) if document else say.format(msg=json.dumps("send:" + text))
                for text in ("one", "two")]
        close = say % "close()" if document else say.format(msg=json.dumps("close"))
        noted = json.loads(self.js(
            "const at = [], sleep = ms => new Promise(r => setTimeout(r, ms));"
            "%s await sleep(500); %s await sleep(300); %s await sleep(300); at" % (*send, close)))["value"]
        connection, frames = self.details()
        sent = {f["payload_data"]: f["at"] for f in frames if f["is_sent"]}
        shown = [sent["one"], sent["two"], connection["closed_at"]]
        if any(abs(a - b) > CLOSE_ENOUGH for a, b in zip(shown, noted)):
            return "frames and close at %s, by the page's clock %s" % (shown, noted)
        done = [*(f["at"] for f in frames), connection["closed_at"]]
        opened = connection.get("opened_at")
        if opened is None and not (self.browser == "firefox" and self.owner == "popup"):
            return "no time of its opening"
        order = [at for at in (opened, *done) if at is not None]
        if order != sorted(order):
            return "times go back: %s" % order
        start = json.loads(self.server.call("evaluate_js", {"expression": "performance.timeOrigin",
                                                            **({"tab_id": self.tab} if self.tab else {})}).text)["value"]
        lines = [re.search(r"\+(\d+\.\d\d)s", line) for line in self.logs().splitlines() if self.url in line]
        since = [m and float(m.group(1)) for m in lines]
        wanted = [round((at - start) / 1000, 2) for at in done]
        if None in since or any(abs(a - b) > 0.011 for a, b in zip(since, wanted, strict=True)):
            return "the summary says %s, wanted %s" % (since, wanted)
        return None

    def slow_navigation(self):
        """What is wrong with the times of two pages' frames, if anything is."""
        self.js("setInterval(() => sock.send('tick'), 50); 1")
        self.server.call("navigate", {"url": self.site.url("/slow?ms=700")})
        new = self.url + "-next"
        self.js("const s = new WebSocket(%s); await new Promise(r => s.onopen = r); s.send('hi');"
                "await new Promise(r => setTimeout(r, 200)); performance.timeOrigin" % json.dumps(new))
        lines = [line for line in self.logs().splitlines() if "ws://" in line]
        wrong = [line for line in lines if (new in line) != bool(re.search(r" \+\d+\.\d\ds", line))]
        if wrong or not any(new in line for line in lines):
            return "wrong lines: %s" % (wrong or lines)[:3]
        logs = json.loads(self.server.call("get_network_logs", {"include_details": True, "type_filter": "websocket"}).text)
        start = json.loads(self.js("performance.timeOrigin"))["value"]
        late = [f for frames in logs["websocket_frames"].values() for f in frames if f["url"] == self.url and f["at"] > start]
        if self.browser == "chrome" and len(late) < 5:
            return "only %d frame(s) of the old page after the new one started" % len(late)
        return None

    def idle(self):
        """What is wrong with the opening of a socket that says nothing at
        first, if anything is."""
        self.server.call("navigate", {"url": self.site.url("/basic.html")})
        noted = json.loads(self.js(
            "window.quiet = new WebSocket(%s); const now = () => performance.timeOrigin + performance.now();"
            "await new Promise(r => quiet.onopen = () => r(now()))" % json.dumps(self.url)))["value"]
        said = None
        for step, script in [("once open", None), ("after a frame", "quiet.send('hi'); 1"),
                             ("once closed", "quiet.close(); await new Promise(r => quiet.onclose = () => r(1))")]:
            if script:
                self.js(script)
            time.sleep(0.3)
            logs = json.loads(self.server.call("get_network_logs", {"include_details": True, "url_filter": self.url}).text)
            listed = logs.get("websocket_closes" if step == "once closed" else "websocket_open", {})
            opened = [connection.get("opened_at") for connection in listed.values()]
            if len(opened) != 1 or opened[0] is None or abs(opened[0] - noted) > CLOSE_ENOUGH:
                return "%s: opened at %s, by the page's clock %s" % (step, opened, noted)
            if said not in (None, opened[0]):
                return "%s: opened at %s, and before at %s" % (step, opened[0], said)
            said = opened[0]
        return None

    def close_popup(self):
        if self.tab:
            self.server.call("close_tab", {"tab_id": self.tab})

    def clean(self):
        self.close_popup()
        if self.owner == "service-worker":
            self.server.call("navigate", {"url": self.site.url("/second.html")})
            self.server.call("evaluate_js", {"expression": "const all = await navigator.serviceWorker.getRegistrations();"
                                                           "await Promise.all(all.map(r => r.unregister())); 1"})


def run_cell(server, site, port, owner, cause):
    cell = Cell(server, site, port, owner, cause)
    try:
        if cause != "idle":
            cell.open()
        check = {"times": cell.times, "slow-navigation": cell.slow_navigation, "idle": cell.idle}.get(cause)
        if (owner, cause) == ("service-worker", "tab-navigated"):
            check = cell.goes_on
        if check:
            wrong = check()
            return ("FAIL", wrong.replace(cell.url, "<url>")) if wrong else ("PASS", "")
        cell.end()
        lines = cell.closes()
        verdict = "PASS" if len(lines) == 1 else "FAIL"
        detail = lines[0].split(" ", 1)[1] if len(lines) == 1 else "%d close lines" % len(lines)
        if verdict == "PASS" and cell.page_left() and cell.current():
            verdict, detail = "FAIL", "with current_navigation_only: %s" % cell.current()[:3]
    except Exception as error:  # a cell that cannot run is a failure
        verdict, detail = "FAIL", str(error)
    finally:
        cell.clean()
    return verdict, detail.replace(cell.url, "<url>")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="owner or owner/cause")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser] + ([] if args.visible else ["--headless"])
    site = Site()
    port = ws_server.start()
    Cell.browser = args.browser
    server = Server(command, timeout=120)
    failures = cells = 0
    try:
        for owner, causes in OWNERS.items():
            for cause in causes:
                if args.only and args.only not in (owner, "%s/%s" % (owner, cause)):
                    continue
                if (args.browser, owner) == ("firefox", "service-worker"):
                    continue
                verdict, detail = run_cell(server, site, port, owner, cause)
                cells += 1
                failures += verdict == "FAIL"
                print("%s %-20s %-22s %s" % (verdict, owner, cause, detail), flush=True)
    finally:
        server.close()
        site.stop()
    print("WebSocket matrix (%s): %d cells, %d failure(s)" % (args.browser, cells, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
