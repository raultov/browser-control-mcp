import re, sys, threading, http.server
sys.path.insert(0, 'tests/compare')
from mcp_client import Server
PAGE = b"""<!doctype html><body>
<div id=a onclick="window.hits.a++">Attribute card</div>
<div id=b>Listener card</div>
<div id=c>Property card</div>
<script>window.hits={a:0,b:0,c:0};
b.addEventListener('click',()=>hits.b++); c.onclick=()=>hits.c++;</script>"""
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
    for sel in ('#b', '#c'):
        s.call('click_element', {'selector': sel})
    print('hits after clicking #b and #c by CSS:', s.call('evaluate_js', {'expression': 'JSON.stringify(hits)'}).short())
    snap = s.call('snapshot', {}).text
    print(snap)
    missing = [name for name in ('Attribute card', 'Listener card', 'Property card')
               if not any(name in l and re.search(r'\[ref=e\d+\]', l) for l in snap.splitlines())]
    if missing:
        print('BUG: clickable elements with a working click handler have no ref:', missing)
        sys.exit(1)
    print('OK')
finally:
    s.close()
