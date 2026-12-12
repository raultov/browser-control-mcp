import json, sys, threading, http.server
sys.path.insert(0, 'tests/compare')
from mcp_client import Server
PAGE = b"""<!doctype html><style>
@layer base, theme;
@layer base { #t { color: rgb(255, 0, 0) !important; } }
@layer theme { #t { color: rgb(0, 0, 255) !important; } }
</style><div id="t">T</div>"""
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
    r = s.call('get_css_styles', {'selector': '#t'})
    data = json.loads(r.text[r.text.index('{'):])
    print('computed color:', data['computed']['color'])
    applied = [d['value'] for m in data['matched'] for d in m['declarations']
               if d['name'] == 'color' and not d.get('overridden')]
    print('declarations of color not marked overridden:', applied)
    ok = applied == ['rgb(255, 0, 0)']
    print('OK' if ok else 'BUG: the applied declaration is marked overridden')
    sys.exit(0 if ok else 1)
finally:
    s.close()
