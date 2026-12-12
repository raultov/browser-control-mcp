import os, sys, threading, json
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "tests", "compare"))
from mcp_client import Server

# White text slotted into a shadow root whose wrapper paints it black: it shows white on black.
PAGE = b"""<!doctype html><html lang=en><head><title>Audit</title><style>body{background:#fff}</style></head><body>
<x-h id=h><span slot=s id=wt style="color:#fff">White text on black</span></x-h>
<script>customElements.define('x-h', class extends HTMLElement{constructor(){super();
this.attachShadow({mode:'open'}).innerHTML='<div style="background:#000;padding:8px"><slot name=s></slot></div>'}});</script>
</body></html>"""

class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(PAGE)))
        self.end_headers()
        self.wfile.write(PAGE)

httpd = ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
browser = sys.argv[1] if len(sys.argv) > 1 else "chrome"
s = Server(["target/release/browser-control-mcp", "--headless", "--tool-groups", "perf", "--browser", browser], timeout=60)
try:
    s.call("navigate", {"url": f"http://127.0.0.1:{httpd.server_address[1]}/au.html"})
    bg = s.call("evaluate_js", {"expression": "getComputedStyle(h.shadowRoot.firstElementChild).backgroundColor"}).short(80)
    print("shadow wrapper background:", bg)
    r = s.call("audit_page", {"categories": ["accessibility"]})
    report = json.loads(r.text[r.text.index("{"):])
    listed = [e for c in report.get("failed", []) if c["id"] == "color-contrast" for e in c["elements"]]
    print("color-contrast elements:", listed)
    ok = not any(e.get("selector") == "#wt" for e in listed)
    if not ok:
        print("BUG: slotted white text on a black shadow layer listed as low contrast")
finally:
    s.close()
sys.exit(0 if ok else 1)
