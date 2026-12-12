import os, sys, threading, urllib.request
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "tests", "compare"))
from mcp_client import Server

armed = set()

class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass
    def do_GET(self):
        if self.path.startswith("/arm"):
            armed.add(1)
            body, status, extra = b"", 204, []
        elif self.path.startswith("/flip") and armed:
            body, status, extra = b"<title>401</title>", 401, [("WWW-Authenticate", 'Basic realm="flip"')]
        else:
            body, status, extra = b"<title>Flip</title><h1>Open</h1>", 200, []
        self.send_response(status)
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        for k, v in extra:
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(body)

httpd = ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
base = f"http://127.0.0.1:{httpd.server_address[1]}"
s = Server(["target/release/browser-control-mcp", "--headless"], timeout=60)
try:
    r = s.call("navigate", {"url": base + "/flip"})
    print("navigate:", r.is_error, r.short())
    urllib.request.urlopen(base + "/arm").read()  # the session expires: /flip now answers 401
    r = s.call("reload")
    print("reload:", r.is_error, r.short(300))
    ok = r.is_error and 'HTTP authentication (Basic, realm "flip")' in r.text
    print("OK" if ok else "BUG: reload onto a 401 page did not fail naming the authentication")
finally:
    s.close()
sys.exit(0 if ok else 1)
