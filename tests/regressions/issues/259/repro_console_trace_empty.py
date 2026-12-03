import sys, threading, time, re
sys.path.insert(0, 'tests/compare')
from mcp_client import Server
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler
PAGE = b"<script>console.trace();console.assert(false);console.log('END')</script>"
class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        self.send_response(200); self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(PAGE))); self.end_headers(); self.wfile.write(PAGE)
srv = ThreadingHTTPServer(('127.0.0.1', 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
s = Server(['target/release/browser-control-mcp', '--headless', '--browser', 'firefox'])
try:
    s.call('navigate', {'url': 'http://127.0.0.1:%d/k.html' % srv.server_port}, timeout=90)
    time.sleep(1)
    r = s.call('get_console_logs', {'limit': 200}, timeout=60)
    print(r.text)
    empty = [l for l in r.text.splitlines() if re.match(r'^\[[^\]]+\]\s*(@|$)', l)]
    if empty:
        print('BUG: console messages listed with no text:', empty)
        sys.exit(1)
    print('OK')
finally:
    s.close(); srv.shutdown()
