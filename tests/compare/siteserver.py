"""The test site: the pages under `site/` plus endpoints a static server
cannot give (redirects, status codes, slow answers, form posts, cookies,
basic auth, a session that expires, downloads, a PDF, a CSP header, an event stream). It runs in a thread of the
benchmark on 127.0.0.1 and a free port; `localhost` on the same port is
another origin, for frames and requests across origins.
"""

import base64
import gzip
import json
import os
import struct
import threading
import time
import urllib.parse
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer

SITE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "site")

# A one-page PDF saying "PDF page".
PDF = (b"%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n"
       b"2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n"
       b"3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 300 144]/Contents 4 0 R"
       b"/Resources<</Font<</F1 5 0 R>>>>>>endobj\n"
       b"4 0 obj<</Length 41>>stream\nBT /F1 24 Tf 40 70 Td (PDF page) Tj ET\nendstream endobj\n"
       b"5 0 obj<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>endobj\n"
       b"trailer<</Root 1 0 R>>\n%%EOF\n")


# The WWW-Authenticate headers a 401 of /challenge (and an expired /session)
# sends for each `scheme`: one list item per header.
CHALLENGES = {
    "basic": ['Basic realm="c"'],
    "digest": ['Digest realm="c", qop="auth", nonce="dcd98b7102dd2f0e", opaque="5ccc069c403e"'],
    "ntlm": ["NTLM"],
    "negotiate": ["Negotiate"],
    "bearer": ['Bearer realm="api", error="invalid_token"'],
    "custom": ['Custom realm="c"'],
    "quoted-comma": ['Bearer realm="api, Basic realm=c"'],
    "bearer-then-basic": ['Bearer realm="api", Basic realm="c"'],
    "bearer-and-basic-headers": ['Bearer realm="api"', 'Basic realm="c"'],
}


def silence(ms):
    """A silent mono 8 kHz 8-bit WAV `ms` long, made at run time (no
    binary in the repository) for the media page."""
    samples = 8 * ms
    header = struct.pack("<4sI4s4sIHHIIHH4sI", b"RIFF", 36 + samples, b"WAVE", b"fmt ", 16,
                         1, 1, 8000, 8000, 1, 8, b"data", samples)
    return header + b"\x80" * samples


class Handler(SimpleHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=SITE, **kwargs)

    def log_message(self, *args):
        pass

    def handle(self):
        try:
            super().handle()
        except (BrokenPipeError, ConnectionResetError):
            pass  # the client went away first (an aborted fetch, a closed event stream)

    def finish(self):
        try:
            super().finish()
        except OSError:
            pass  # the same, at the last flush

    def end_headers(self):
        # Every answer fresh: a cached page would hide a request. Except
        # /kept.html, which a browser may keep in its back-forward cache.
        if urllib.parse.urlsplit(self.path).path != "/kept.html":
            self.send_header("Cache-Control", "no-store")
        super().end_headers()

    def send_body(self, status, body, content_type="text/html; charset=utf-8", headers=()):
        data = body.encode() if isinstance(body, str) else body
        self.send_response(status)
        if content_type:
            self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(data)))
        for name, value in headers:
            self.send_header(name, value)
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(data)

    def redirect(self, status, to):
        self.send_response(status)
        self.send_header("Location", to)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def do_GET(self):
        url = urllib.parse.urlsplit(self.path)
        query = dict(urllib.parse.parse_qsl(url.query))
        path = url.path
        if path == "/redirect":
            return self.redirect(302, query.get("to", "/basic.html"))
        if path == "/kept.html":
            return self.send_body(200, "<!doctype html><title>Kept</title><h1>Kept page</h1>" + query.get("html", ""))
        if path == "/page":
            # The page `html` gives, answered with `status` after `ms`, and a
            # `Set-Cookie` with `cookie`; the connection closes after it with `close`.
            time.sleep(int(query.get("ms", "0")) / 1000)
            headers = [("Connection", "close")] if "close" in query else []
            headers += [("Set-Cookie", query["cookie"])] if "cookie" in query else []
            return self.send_body(int(query.get("status", "200")), "<!doctype html>" + query.get("html", ""), headers=headers)
        if path == "/after":
            # What `to`, another path of the site, gives, after `ms`.
            time.sleep(int(query.get("ms", "0")) / 1000)
            self.path = query["to"]
            return self.do_GET()
        if path == "/hangup":
            # No answer: the connection closes.
            self.close_connection = True
            return None
        if path == "/raw":
            # The bytes `hex` gives, of `type` (or of none), gzipped with `gzip`.
            data, zipped = bytes.fromhex(query.get("hex", "")), "gzip" in query
            headers = [("Content-Encoding", "gzip")] if zipped else []
            return self.send_body(200, gzip.compress(data) if zipped else data, query.get("type"), headers=headers)
        if path == "/bytes":
            return self.send_body(200, b"x" * int(query.get("n", "0")), "text/plain")
        if path == "/chain":
            return self.redirect(301, "/chain2")
        if path == "/chain2":
            return self.redirect(302, "/second.html")
        if path.startswith("/status/"):
            code = int(path.rsplit("/", 1)[1])
            page = f"<!doctype html><title>Status {code}</title><h1>Status {code}</h1>"
            return self.send_body(code, "" if code == 204 else page)
        if path == "/slow":
            time.sleep(int(query.get("ms", "2000")) / 1000)
            return self.send_body(200, "<!doctype html><title>Slow</title><h1>Slow page</h1>")
        if path == "/setcookie":
            cookies = [("Set-Cookie", "session=abc123; Path=/; HttpOnly"), ("Set-Cookie", "theme=dark; Path=/")]
            return self.send_body(200, "<!doctype html><title>Cookies</title><h1>Cookies set</h1>", headers=cookies)
        if path == "/auth":
            expected = "Basic " + base64.b64encode(b"user:pass").decode()
            if self.headers.get("Authorization") != expected:
                return self.send_body(401, "<!doctype html><title>Unauthorized</title>",
                                      headers=[("WWW-Authenticate", 'Basic realm="bench"')])
            return self.send_body(200, "<!doctype html><title>Authorized</title><h1>Welcome</h1>")
        if path == "/challenge":
            # A 401 with the challenges CHALLENGES names for `scheme`.
            challenges = [("WWW-Authenticate", c) for c in CHALLENGES[query.get("scheme", "basic")]]
            return self.send_body(401, "<!doctype html><title>Challenge</title><h1>Challenge page</h1>",
                                  headers=challenges)
        if path == "/session":
            # A page whose session /session/expire ends: it then answers 401
            # with the challenges of the scheme expire named (Basic by
            # default), until /session/renew. A move back asks again: never
            # cached, and its WebSocket (refused) keeps it out of Chrome's
            # back-forward cache, which restores a no-store page.
            no_store = [("Cache-Control", "no-store")]
            expired = getattr(self.server, "session_expired", None)
            if expired:
                challenges = [("WWW-Authenticate", c) for c in CHALLENGES[expired]]
                return self.send_body(401, "<!doctype html><title>Expired</title>",
                                      headers=no_store + challenges)
            page = ("<!doctype html><title>Session</title><h1>Session page</h1>"
                    "<script>window.socket = new WebSocket('ws://' + location.host + '/no-socket')</script>")
            return self.send_body(200, page, headers=no_store)
        if path in ("/session/expire", "/session/renew"):
            expired = path == "/session/expire"
            self.server.session_expired = query.get("scheme", "basic") if expired else None
            return self.send_body(200, "ok", "text/plain")
        if path == "/turning":
            # The page `html` gives, until /turn/on: then what `to`, another
            # path of the site, gives, until /turn/off.
            if getattr(self.server, "turned", False):
                self.path = query["to"]
                return self.do_GET()
            return self.send_body(200, "<!doctype html>" + query.get("html", ""))
        if path in ("/turn/on", "/turn/off"):
            self.server.turned = path == "/turn/on"
            return self.send_body(200, "ok", "text/plain")
        if path == "/download":
            return self.send_body(200, "a,b\n1,2\n", "text/csv", [("Content-Disposition", "attachment; filename=data.csv")])
        if path == "/data.csv":
            return self.send_body(200, "a,b\n1,2\n", "text/csv")
        if path == "/doc.pdf":
            return self.send_body(200, PDF, "application/pdf")
        if path == "/csp":
            body = ("<!doctype html><title>CSP</title><h1>CSP page</h1>"
                    "<script>document.title = 'CSP ran'</script>")
            return self.send_body(200, body, headers=[("Content-Security-Policy", "script-src 'none'")])
        if path == "/api/echo":
            return self.send_body(200, json.dumps({"method": "GET", "query": query}), "application/json")
        if path == "/headers":
            # Answers with the response headers its `h` parameters name:
            # "Name: value" in base64url, so the URL does not show the values.
            named = [base64.urlsafe_b64decode(h).decode() for h in urllib.parse.parse_qs(url.query).get("h", [])]
            headers = [tuple(part.strip() for part in h.split(":", 1)) for h in named if ":" in h]
            return self.send_body(200, "{}", "application/json", headers)
        if path == "/sse":
            # An event stream of a few messages, then the end.
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Connection", "close")
            self.end_headers()
            try:
                for n in range(int(query.get("n", "10"))):
                    self.wfile.write(b"data: m%d\n\n" % n)
                    self.wfile.flush()
                    time.sleep(0.3)
            except OSError:
                pass
            self.close_connection = True
            return None
        if path == "/silence.wav":
            return self.send_body(200, silence(int(query.get("ms", "1000"))), "audio/wav")
        if path == "/":
            return self.redirect(302, "/basic.html")
        return super().do_GET()

    def do_POST(self):
        length = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(length).decode("utf-8", "replace")
        path = urllib.parse.urlsplit(self.path).path
        if path == "/api/echo":
            answer = {"method": "POST", "body": body, "type": self.headers.get("Content-Type")}
            return self.send_body(200, json.dumps(answer), "application/json")
        if path == "/sent":
            return self.send_body(200, str(length), "text/plain")
        if path == "/post":
            fields = urllib.parse.parse_qsl(body, keep_blank_values=True)
            items = "".join(f"<li>{urllib.parse.quote(k)}={urllib.parse.quote(v)}</li>" for k, v in fields)
            page = f"<!doctype html><title>Posted</title><h1>Posted</h1><ul id='fields'>{items}</ul>"
            return self.send_body(200, page)
        return self.send_body(404, "not found", "text/plain")


class Site:
    """The site, served until `stop`."""

    def __init__(self):
        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.httpd.daemon_threads = True
        self.port = self.httpd.server_address[1]
        self.thread = threading.Thread(target=self.httpd.serve_forever, daemon=True)
        self.thread.start()

    def url(self, path):
        return f"http://127.0.0.1:{self.port}{path}"

    def other_origin(self, path):
        return f"http://localhost:{self.port}{path}"

    def stop(self):
        self.httpd.shutdown()
