import sys, threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
sys.path.insert(0, 'tests/compare')
from mcp_client import Server

PAGE = ("<!doctype html><title>p</title><link rel=icon href='data:,'><h1>Top</h1>"
        "<form><input name=%s aria-label=field><button>Go</button></form>")
NAMES = ['plain', 'shadowRoot', 'childNodes', 'getRootNode', 'localName', 'nodeType', 'getAttribute']


class Page(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        body = (PAGE % self.path[1:]).encode()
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
    for name in NAMES:
        s.call('navigate', {'url': f'http://127.0.0.1:{web.server_address[1]}/{name}'})
        r = s.call('snapshot')
        missing = [role for role in ('heading "Top"', 'textbox "field"', 'button "Go"') if role not in r.text]
        bad |= bool(missing)
        print('BUG' if missing else 'ok', browser, 'field named', name, '| missing from the snapshot:', ', '.join(missing) or 'nothing')
    s.close()
sys.exit(1 if bad else 0)
