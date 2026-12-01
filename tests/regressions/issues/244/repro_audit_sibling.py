import sys, threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
sys.path.insert(0, "tests/compare")
from mcp_client import Server

PAGE = (b"<!doctype html><html lang=en><head><title>T</title></head><body>"
        b"<div style='position:relative;width:300px;height:80px'>"
        b"<div style='position:absolute;inset:0;background:#000'></div>"
        b"<p id=over style='position:absolute;top:10px;left:10px;color:#fff;margin:0;font-size:16px'>White on black banner</p>"
        b"</div></body></html>")


class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(PAGE)))
        self.end_headers()
        self.wfile.write(PAGE)


httpd = ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
s = Server(["target/release/browser-control-mcp", "--headless", "--tool-groups", "perf"])
try:
    s.call("navigate", {"url": f"http://127.0.0.1:{httpd.server_address[1]}/"})
    r = s.call("audit_page", {"categories": ["accessibility"]})
finally:
    s.close()
print(r.text)
if "#over" in r.text and "contrast 1.00:1" in r.text:
    print("BUG: white text on an opaque black layer reported as contrast 1.00:1")
    sys.exit(1)
