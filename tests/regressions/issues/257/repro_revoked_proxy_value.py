import sys, threading
sys.path.insert(0, 'tests/compare')
from mcp_client import Server
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler
class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        b = b'<p>x</p>'
        self.send_response(200); self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(b))); self.end_headers(); self.wfile.write(b)
srv = ThreadingHTTPServer(('127.0.0.1', 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
browser = sys.argv[1] if len(sys.argv) > 1 else 'chrome'
s = Server(['target/release/browser-control-mcp', '--headless', '--browser', browser])
try:
    s.call('navigate', {'url': 'http://127.0.0.1:%d/' % srv.server_port}, timeout=90)
    code = "(() => { const r = Proxy.revocable({}, {}); r.revoke(); return r.proxy; })()"
    r = s.call('evaluate_js', {'expression': code}, timeout=60)
    print('evaluate_js:', 'isError =', r.is_error, '|', r.short(300))
    if r.is_error:
        print('BUG: the code threw nothing, but evaluate_js failed')
        sys.exit(1)
    print('OK')
finally:
    s.close(); srv.shutdown()
