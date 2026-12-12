import sys, threading, http.server
sys.path.insert(0, 'tests/compare')
from mcp_client import Server
PAGE = b"""<!doctype html><div id="h"></div>
<script>document.getElementById('h').attachShadow({mode:'open'}).textContent = 'shadow' + '-only-text';</script>"""
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200); self.send_header('Content-Type', 'text/html'); self.end_headers(); self.wfile.write(PAGE)
    def log_message(self, *a): pass
httpd = http.server.HTTPServer(('127.0.0.1', 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
browser = sys.argv[1] if len(sys.argv) > 1 else 'chrome'
s = Server(['target/release/browser-control-mcp', '--headless', '--browser', browser])
try:
    s.call('navigate', {'url': 'http://127.0.0.1:%d/' % httpd.server_port})
    shown = s.call('evaluate_js', {'expression': "document.getElementById('h').shadowRoot.textContent"})
    print('shadow root text:', shown.short())
    r = s.call('wait_for', {'text': 'shadow-only-text', 'timeout_ms': 3000})
    print('wait_for isError=%s: %s' % (r.is_error, r.short(300)))
    if r.is_error:
        print('BUG: wait_for does not see text that is a direct child of an open shadow root')
        sys.exit(1)
    print('OK')
finally:
    s.close()
