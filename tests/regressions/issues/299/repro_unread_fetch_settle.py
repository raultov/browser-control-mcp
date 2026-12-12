import sys, threading
sys.path.insert(0, 'tests/compare')
from mcp_client import Server
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler

PAGE = (b"<!doctype html><button id=b onclick=\"fetch('/api/ping')\">b</button>"
        b"<link rel=icon href=data:,>")


class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def do_GET(self):
        body = PAGE if self.path == '/btn.html' else b'pong'
        self.send_response(200)
        self.send_header('Content-Type', 'text/html' if self.path == '/btn.html' else 'text/plain')
        self.send_header('Cache-Control', 'no-store')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)


httpd = ThreadingHTTPServer(('127.0.0.1', 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
browser = sys.argv[1] if len(sys.argv) > 1 else 'chrome'
s = Server(['target/release/browser-control-mcp', '--headless', '--browser', browser], timeout=60)
try:
    s.call('navigate', {'url': 'http://127.0.0.1:%d/btn.html' % httpd.server_address[1]})
    click = s.call('click_element', {'selector': '#b'})
    print('click took %d ms: %s' % (click.ms, click.text.strip().replace('\n', ' ')))
    sys.exit(1 if 'still changing' in click.text else 0)
finally:
    s.close()
