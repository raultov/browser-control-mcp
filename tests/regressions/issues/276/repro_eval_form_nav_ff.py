import sys, json, threading
sys.path.insert(0, 'tests/compare')
from mcp_client import Server
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler

class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        body = b"<form id=g action=/b></form>" if self.path == '/a' else b"<title>B</title>b"
        self.send_response(200); self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(body))); self.end_headers(); self.wfile.write(body)

srv = ThreadingHTTPServer(('127.0.0.1', 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
base = 'http://127.0.0.1:%d' % srv.server_address[1]
s = Server(['target/release/browser-control-mcp', '--headless'] + sys.argv[1:], timeout=60)
try:
    s.call('navigate', {'url': base + '/a'})
    r = s.call('evaluate_js', {'expression': "setTimeout(() => document.getElementById('g').submit(), 300); await new Promise(() => {})"})
    where = s.call('evaluate_js', {'expression': 'location.pathname'})
    print('evaluate_js (%d ms):' % r.ms, r.short(200))
    print('page is now at:', where.short())
    if json.loads(where.text).get('value') == '/b' and 'navigated' not in r.text:
        print('BUG: a form submission while the code awaits is not reported as a navigation')
        sys.exit(1)
finally:
    s.close()
