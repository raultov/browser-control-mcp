import sys, threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
sys.path.insert(0, "tests/compare")
from mcp_client import Server

PAGE = b"""<!doctype html><html lang="en"><head><title>A</title></head><body><h1>A</h1>
<div aria-hidden="true"><div id="host"></div><img id="light" src="data:," width="40" height="40"></div>
<script>document.getElementById('host').attachShadow({mode:'open'}).innerHTML='<img id="shadowimg" src="data:," width="40" height="40">';</script>
</body></html>"""


class H(BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(PAGE)))
        self.end_headers()
        self.wfile.write(PAGE)

    def log_message(self, *a):
        pass


httpd = ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
browser = sys.argv[1] if len(sys.argv) > 1 else "chrome"
s = Server(["target/release/browser-control-mcp", "--headless", "--browser", browser, "--tool-groups", "perf"], timeout=60)
try:
    s.call("navigate", {"url": "http://127.0.0.1:%d/" % httpd.server_port})
    r = s.call("audit_page", {"categories": ["accessibility"]})
    print(r.text)
finally:
    s.close()
    httpd.shutdown()
light = "#light" in r.text
shadow = "#shadowimg" in r.text
print("light-DOM img under aria-hidden listed: %s; shadow img under aria-hidden listed: %s" % (light, shadow))
if shadow and not light:
    print("BUG: audit_page lists an image inside an aria-hidden host's shadow root")
    sys.exit(1)
