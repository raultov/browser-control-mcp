import sys, threading
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler
sys.path.insert(0, "tests/compare")
from mcp_client import Server

PAGES = {
    "/ascii": "<p>xy" + "a" * 400 + "</p><p>tail-ascii</p>",
    "/emoji": "<p>xy" + "\U0001F600" * 200 + "</p><p>tail-emoji</p>",
}


class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        body = PAGES.get(self.path, "").encode("utf-8")
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


httpd = ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
port = httpd.server_address[1]
s = Server(["target/release/browser-control-mcp", "--headless"], timeout=60)
bad = False
try:
    for path in ("/ascii", "/emoji"):
        s.call("navigate", {"url": f"http://127.0.0.1:{port}{path}"})
        r = s.call("snapshot", {})
        print(path, "snapshot isError:", r.is_error, "|", ascii(r.short(200)))
        if r.is_error or "tail-" not in r.text:
            bad = True
    if bad:
        print("BUG: snapshot fails on a paragraph whose 300-unit cut splits an emoji")
    sys.exit(1 if bad else 0)
finally:
    s.close()
