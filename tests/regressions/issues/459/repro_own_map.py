import json, sys, threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
sys.path.insert(0, 'tests/compare')
from mcp_client import Server

class Page(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        own = '<script>class Map {}</script>' if self.path == '/own' else ''
        body = ("<!doctype html><title>shop</title><link rel=icon href='data:,'>"
                "<script>window.m = new Map([[1, 2], [3, 4]])</script>" + own).encode()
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
    got = {}
    for path in ('/plain', '/own'):
        s.call('navigate', {'url': f'http://127.0.0.1:{web.server_address[1]}{path}'})
        r = s.call('evaluate_js', {'expression': 'window.m'})
        got[path] = None if r.is_error else json.loads(r.text).get('description')
    s.close()
    wrong = got['/plain'] == 'Map(2)' and got['/own'] != 'Map(2)'
    bad |= wrong
    print(('BUG' if wrong else 'ok'), browser, 'plain page:', got['/plain'], '| page with class Map:', got['/own'])
sys.exit(1 if bad else 0)
