import sys, json, threading
sys.path.insert(0, 'tests/compare')
from mcp_client import Server
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler


class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        body = b"<!doctype html><link rel=icon href=data:,><button id=b onclick=\"console.log('clicked')\">b</button>"
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)


httpd = ThreadingHTTPServer(('127.0.0.1', 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
base = 'http://127.0.0.1:%d' % httpd.server_address[1]
browser = sys.argv[1] if len(sys.argv) > 1 else 'chrome'
s = Server(['target/release/browser-control-mcp', '--headless', '--browser', browser], timeout=60)
try:
    back = json.loads(s.call('open_tab', {'url': base + '/a.html'}).text)['tab_id']
    s.call('open_tab', {'url': base + '/b.html'})
    click = s.call('click_element', {'tab_id': back, 'selector': '#b'})
    logs = s.call('get_console_logs', {'tab_id': back}).text
    print('click on background tab %s took %d ms: %s' % (back, click.ms, click.text.strip()))
    print('clicked logged: %s' % ('clicked' in logs))
    sys.exit(1 if click.ms > 3000 else 0)
finally:
    s.close()
