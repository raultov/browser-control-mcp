"""Every outcome of a request, as get_network_logs lists it, on one browser.

A request ends in one of many ways: answered (a status, after redirects or
not), failed before an answer (aborted by the page, refused, unknown host,
an unsafe port, blocked by CORS), or canceled by the page after its answer
(a closed EventSource). Each browser reports them on its own protocol, and
the issues about them were found one at a time (#198, #212, #241). Each
outcome must be listed exactly once, saying how it ended; and each kind of
request (the document of an iframe, an object or an embed, a script, a
stylesheet, an image, a font, a media file, a fetch, an XHR, a worker, a
shared worker, an EventSource, a beacon) with its answer and the type
Chrome names it by, on both browsers: the kinds were checked for their
type alone, and one whose answer a browser does not report stayed
`pending` with the right type (#247). A redirected request's final
response must have its own headers, not its hop's `Location`: Chrome
reports a hop's headers in events that name no hop, and they were
merged into the final response about one time in three (#357), so that
cell redirects 15 requests, each made by a page as it loads. A cell a browser reports to no protocol the
server reads is skipped, saying why (each in the README's
get_network_logs row).

Usage (from the repository root):
    python3 -I tests/differential/outcome_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only outcome]
Exits 1 when a cell fails.
"""

import argparse
import json
import os
import re
import socket
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402
from siteserver import Site  # noqa: E402


def closed_port():
    """A local port nothing listens on (bound, then released)."""
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def fetch(url, token):
    """Fetches `url` (tagged with `token`), waiting for how it ends."""
    tagged = url + ("&" if "?" in url else "?") + "outcome=" + token
    return ("await fetch(%s).then(r => r.text().then(() => 'status ' + r.status), e => 'failed ' + e.name)"
            % json.dumps(tagged))


def aborted(url, token):
    """Fetches `url` and aborts it before its answer."""
    tagged = url + ("&" if "?" in url else "?") + "outcome=" + token
    return ("await (async () => { const c = new AbortController(); const p = fetch(%s, {signal: c.signal})"
            ".then(() => 'answered', e => 'failed ' + e.name); setTimeout(() => c.abort(), 200); return p; })()"
            % json.dumps(tagged))


def event_source(url, token):
    """Opens an EventSource on `url` and closes it on its first message."""
    tagged = url + ("&" if "?" in url else "?") + "outcome=" + token
    return ("await new Promise(done => { const es = new EventSource(%s); "
            "es.onmessage = () => { es.close(); done('closed'); }; setTimeout(() => done('no message'), 5000); })"
            % json.dumps(tagged))


def started(make, url, token):
    """Starts the request `make` (JavaScript, `%s` the tagged URL) makes."""
    tagged = url + ("&" if "?" in url else "?") + "outcome=" + token
    return "(() => { %s; return 'started'; })()" % (make % json.dumps(tagged))


# Each kind of request: how the page makes it, and its type in the line,
# which must say how it ended too: a kind a browser reports no end of
# stayed `pending` with the right type (#247).
ADD = "const e = document.createElement('%s'); Object.assign(e, {%s: %%s}); document.body.append(e)"
INNER = "const e = document.createElement('%s'); e.type = 'text/html'; e.%s = %%s; document.body.append(e)"
KINDS = {
    "type-document": (ADD % ("iframe", "src"), "/basic.html", "[Document]"),
    "type-object": (INNER % ("object", "data"), "/basic.html", "[Document]"),
    "type-embed": (INNER % ("embed", "src"), "/basic.html", "[Document]"),
    "type-script": (ADD % ("script", "src"), "/probe-lib.js", "[Script]"),
    "type-stylesheet": ("const e = document.createElement('link'); e.rel = 'stylesheet'; e.href = %s; "
                        "document.head.append(e)", "/api/echo", "[Stylesheet]"),
    "type-image": (ADD % ("img", "src"), "/api/echo", "[Image]"),
    "type-font": ("new FontFace('Outcome', 'url(' + %s + ')').load().catch(() => {})", "/api/echo", "[Font]"),
    "type-media": (ADD % ("audio", "src"), "/silence.wav", "[Media]"),
    "type-fetch": ("fetch(%s).catch(() => {})", "/api/echo", "[Fetch]"),
    "type-xhr": ("const x = new XMLHttpRequest(); x.open('GET', %s); x.send()", "/api/echo", "[XHR]"),
    "type-worker": ("new Worker(%s)", "/probe-worker.js", "[Script]"),
    "type-shared-worker": ("new SharedWorker(%s)", "/probe-worker.js", "[Script]"),
    "type-eventsource": ("const es = new EventSource(%s); es.onmessage = () => es.close()", "/sse?n=2",
                         "[EventSource]"),
    "type-beacon": ("navigator.sendBeacon(%s, 'b')", "/api/echo", "[Ping]"),
}


# Each outcome: how the page makes the request (from the site's base, the
# other origin and a closed port), and what its line must say; then each
# kind of request, and its type.
def outcomes(site, port):
    kinds = {kind: (started(make, site.url(path), kind), ("=> 20", wanted))
             for kind, (make, path, wanted) in KINDS.items()}
    return {**ended(site, port), **kinds}


def ended(site, port):
    return {
        "ok": (fetch(site.url("/api/echo"), "ok"), "=> 200"),
        "not-found": (fetch(site.url("/status/404"), "not-found"), "=> 404"),
        "server-error": (fetch(site.url("/status/500"), "server-error"), "=> 500"),
        "redirect": (fetch(site.url("/redirect?to=%2Fapi%2Fecho"), "redirect"), "(after 1 redirect from"),
        "aborted": (aborted(site.url("/slow?ms=3000"), "aborted"), "failed: "),
        "refused": (fetch("http://127.0.0.1:%d/x" % port, "refused"), "failed: "),
        "unknown-host": (fetch("http://outcome-matrix.invalid/x", "unknown-host"), "failed: "),
        "unsafe-port": (fetch("http://127.0.0.1:9/x", "unsafe-port"), "failed: "),
        "cors": (fetch(site.other_origin("/api/echo"), "cors"), "blocked by CORS"),
        "eventsource-closed": (event_source(site.url("/sse?n=20"), "eventsource-closed"), "canceled by the page"),
    }


# The cells a browser reports to no protocol the server reads, and why
# (each in the README's get_network_logs row): skipped, not failed.
GAPS = {
    ("firefox", "unsafe-port"): "Firefox reports nothing of a request it refuses before sending it",
    ("firefox", "eventsource-closed"): "Firefox reports a request the page canceled after its answer as completed",
    ("firefox", "type-object"): "Firefox reports the request of an <object>'s document, and nothing after it",
    ("firefox", "type-embed"): "Firefox reports the request of an <embed>'s document, and nothing after it",
    ("firefox", "type-shared-worker"): "Firefox reports nothing of a shared worker's script to the tab",
    ("firefox", "type-eventsource"): "Firefox gives an EventSource no destination nor initiator type",
    ("firefox", "type-beacon"): "Firefox gives a beacon no destination nor initiator type",
}


def run_cell(server, outcome, make, wanted):
    wanted = (wanted,) if isinstance(wanted, str) else wanted
    said = lambda line: all(part in line for part in wanted)  # noqa: E731
    page = server.call("evaluate_js", {"expression": make}, timeout=30)
    if page.is_error:
        return False, "evaluate_js: " + page.short(160)
    token = "outcome=" + outcome
    text = ""
    for _ in range(12):
        time.sleep(0.5)
        text = server.call("get_network_logs", {"url_filter": token}).text
        lines = [line for line in text.splitlines() if token in line and " => " in line]
        if len(lines) == 1 and said(lines[0]):
            time.sleep(1)  # a late copy from another feed would show now
            text = server.call("get_network_logs", {"url_filter": token}).text
            lines = [line for line in text.splitlines() if token in line and " => " in line]
            return len(lines) == 1 and said(lines[0]), " | ".join(lines)[:220]
    lines = [line for line in text.splitlines() if token in line]
    return False, ("page: %s; lines: %s" % (page.short(60), " | ".join(lines)))[:260]


REDIRECTS = 15


class KeepAlive(BaseHTTPRequestHandler):
    """/p.html?N fetches /a?N as it loads, which redirects (302) to /b?N,
    over kept-alive connections: so Chrome reported the final response
    before the hop's headers came last (a fetch run later did not)."""
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def do_GET(self):
        # A number, so nothing of the request reaches a header as text.
        asked = self.path.split("?", 1)[-1]
        number = int(asked) if asked.isdecimal() else 0
        if self.path.startswith("/a?"):
            self.send_response(302)
            self.send_header("Location", "/b?%d" % number)
            self.send_header("X-Hop", "302")
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        page = self.path.startswith("/p.html?")
        body = ("<script>fetch('/a?%d')</script>" % number).encode() if page else b"end"
        self.send_response(200)
        self.send_header("Content-Type", "text/html" if page else "text/plain")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def run_redirect_headers(server):
    """Loads REDIRECTS pages that each fetch a redirected request: every
    final response must list neither header of its hop (`Location`,
    `X-Hop`), and its hop must keep its `Location`."""
    httpd = ThreadingHTTPServer(("127.0.0.1", 0), KeepAlive)
    httpd.daemon_threads = True
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    base = "http://127.0.0.1:%d" % httpd.server_address[1]
    wrong = []
    try:
        for n in range(REDIRECTS):
            server.call("navigate", {"url": "%s/p.html?%d" % (base, n)}, timeout=30)
            request_id = None
            for _ in range(20):
                text = server.call("get_network_logs", {"url_filter": "/b?%d" % n}).text
                found = re.search(r"^(\S+) GET \S+/b\?%d => 200" % n, text, re.M)
                if found:
                    request_id = found.group(1)
                    break
                time.sleep(0.1)
            if request_id is None:
                return False, "the redirected request of page %d is not listed answered" % n
            details = json.loads(server.call("get_network_logs", {"request_id": request_id}).text)
            headers = {name.lower() for name in (details.get("response_headers") or {})}
            hops = details.get("redirects") or []
            if headers & {"location", "x-hop"} or len(hops) != 1 or not hops[0].get("location"):
                wrong.append("page %d: response headers %s, redirects %s" % (n, sorted(headers), hops))
    finally:
        httpd.shutdown()
    return not wrong, ("%d of %d wrong: " % (len(wrong), REDIRECTS) + "; ".join(wrong))[:260]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="an outcome")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    command = [args.bin, "--browser", args.browser] + ([] if args.visible else ["--headless"])
    site = Site()
    server = Server(command, timeout=120)
    failures = cells = 0
    try:
        server.call("navigate", {"url": site.url("/basic.html")})
        for outcome, (make, wanted) in outcomes(site, closed_port()).items():
            if args.only and args.only != outcome:
                continue
            cells += 1
            gap = GAPS.get((args.browser, outcome))
            if gap:
                print("SKIP %-20s %s" % (outcome, gap), flush=True)
                continue
            try:
                ok, detail = run_cell(server, outcome, make, wanted)
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            failures += not ok
            print("%s %-20s %s" % ("PASS" if ok else "FAIL", outcome, detail if not ok else ""), flush=True)
        if not args.only or args.only == "redirect-headers":
            cells += 1
            try:
                ok, detail = run_redirect_headers(server)
            except Exception as error:  # a cell that cannot run is a failure
                ok, detail = False, str(error)[:220]
            failures += not ok
            print("%s %-20s %s" % ("PASS" if ok else "FAIL", "redirect-headers", detail if not ok else ""), flush=True)
    finally:
        server.close()
        site.stop()
    print("Outcome matrix (%s): %d cells, %d failure(s)" % (args.browser, cells, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
