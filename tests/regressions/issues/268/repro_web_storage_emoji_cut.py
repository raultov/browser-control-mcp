import sys, threading
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler
sys.path.insert(0, "tests/compare")
from mcp_client import Server


class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        body = b"<p>store</p>"
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


httpd = ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
args = ["target/release/browser-control-mcp", "--headless", "--tool-groups", "storage"] + sys.argv[1:]
s = Server(args, timeout=60)
try:
    s.call("navigate", {"url": f"http://127.0.0.1:{httpd.server_address[1]}/"})
    # 1999 'a' then one emoji: the 2000-unit cut falls inside the emoji's surrogate pair.
    s.call("evaluate_js", {"expression": "localStorage.clear(); localStorage.setItem('k1','a'.repeat(1999)+'\\u{1F600}'); localStorage.setItem('k2','plain'); localStorage.length"})
    r = s.call("web_storage", {"action": "get"})
    print("web_storage get:", r.is_error, ascii(r.short(300)))
    bad = r.is_error or '"k1"' not in r.text or '"k2"' not in r.text
    if bad:
        print("BUG: web_storage get fails when a value's 2000-unit cut splits an emoji")
    sys.exit(1 if bad else 0)
finally:
    s.close()
