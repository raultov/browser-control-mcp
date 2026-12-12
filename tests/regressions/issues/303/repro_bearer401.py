import sys, json, threading
sys.path.insert(0, 'tests/compare')
from mcp_client import Server
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler


class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        body = b'<h1>Token expired</h1>'
        self.send_response(401)
        self.send_header('WWW-Authenticate', 'Bearer realm="api", error="invalid_token"')
        self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)


httpd = ThreadingHTTPServer(('127.0.0.1', 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
browser = sys.argv[1] if len(sys.argv) > 1 else 'chrome'
s = Server(['target/release/browser-control-mcp', '--headless', '--browser', browser], timeout=60)
try:
    nav = s.call('navigate', {'url': 'http://127.0.0.1:%d/bearer' % httpd.server_address[1]})
    shown = json.loads(s.call('evaluate_js', {'expression': 'document.body.innerText'}).text)['value']
    print('navigate isError=%s: %s' % (nav.is_error, nav.text.strip().splitlines()[0]))
    print('page shows: %r' % shown)
    sys.exit(1 if nav.is_error and 'Token expired' in shown else 0)
finally:
    s.close()
