import sys, threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
sys.path.insert(0, 'tests/compare')
from mcp_client import Server

PAGE = ("<!doctype html><title>p</title><link rel=icon href='data:,'><script>customElements.define('x-f', "
        "class extends HTMLElement { %s })</script><h1>Top</h1><x-f>text</x-f><button>Ok</button>")
GETTER = "get onclick() { throw new Error('mine') }"


class Page(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        body = (PAGE % (GETTER if self.path == '/getter' else '')).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)


web = ThreadingHTTPServer(('127.0.0.1', 0), Page)
threading.Thread(target=web.serve_forever, daemon=True).start()
bad = False
for browser in sys.argv[1:] or ['chrome', 'firefox']:
    s = Server(['target/release/browser-control-mcp', '--browser', browser, '--headless'], timeout=60)
    for path in ('/plain', '/getter'):
        s.call('navigate', {'url': f'http://127.0.0.1:{web.server_address[1]}{path}'})
        r = s.call('snapshot')
        wrong = r.is_error or 'button "Ok"' not in r.text
        bad |= wrong
        print('BUG' if wrong else 'ok', browser, path, 'snapshot:', 'error' if r.is_error else 'success', '|', r.short(300))
    s.close()
sys.exit(1 if bad else 0)
