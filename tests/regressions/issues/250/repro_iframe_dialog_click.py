import sys, threading
sys.path.insert(0, 'tests/compare')
from mcp_client import Server
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler
PAGES = {'/top.html': "<iframe id=s src=/same.html></iframe>",
         '/same.html': "<button id=b onclick=\"alert('hi')\">Alert</button>"}
class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        b = PAGES.get(self.path, 'nf').encode()
        self.send_response(200); self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(b))); self.end_headers(); self.wfile.write(b)
srv = ThreadingHTTPServer(('127.0.0.1', 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
base = 'http://127.0.0.1:%d' % srv.server_port
s = Server(['target/release/browser-control-mcp', '--headless', '--browser', 'firefox'])
try:
    s.call('navigate', {'url': base + '/top.html'}, timeout=60)
    r = s.call('click_element', {'selector': '#s >>> #b'}, timeout=60)
    print('click_element:', r.ms, 'ms, isError =', r.is_error, '|', r.short(300))
    h = s.call('handle_dialog', {'accept': True}, timeout=30)
    print('handle_dialog:', h.short(200))
    if r.is_error or 'dialog' not in r.text:
        print('BUG: the click opened the alert but click_element did not report it')
        sys.exit(1)
    print('OK')
finally:
    s.close(); srv.shutdown()
