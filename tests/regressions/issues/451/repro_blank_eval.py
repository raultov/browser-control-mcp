"""A click on a link to a server that answers after 3 s, then evaluate_js: does it run in the page that came, or in an empty document?"""
import sys, threading, time
sys.path.insert(0, 'tests/compare')
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from mcp_client import Server

ICON = '<link rel=icon href="data:,">'


class Handler(BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'  # the connection is kept, as servers do

    def do_GET(self):
        if self.path == '/first':
            page = '<!doctype html>' + ICON + '<title>first</title><a id=go href="/later">Go on</a>'
        else:
            time.sleep(3)
            page = '<!doctype html>' + ICON + '<title>Later</title><h1>Later</h1>'
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(page)))
        self.end_headers()
        self.wfile.write(page.encode())

    def log_message(self, *args):
        pass


web = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
web.daemon_threads = True
threading.Thread(target=web.serve_forever, daemon=True).start()
site = 'http://127.0.0.1:%d' % web.server_port
empty = 0
for round_ in range(12):
    s = Server(['target/release/browser-control-mcp', '--headless'], timeout=60)
    s.call('navigate', {'url': site + '/first'})
    s.call('click_element', {'selector': '#go'})
    r = s.call('evaluate_js', {'expression': '[location.pathname, document.title, document.readyState, String(document.body)]'})
    s.close()
    blank = '/later' in r.text and '"Later"' not in r.text
    empty += blank
    print('round %d: %d ms, isError %s, %s' % (round_ + 1, r.ms, r.is_error, ' '.join(r.text.split())), flush=True)
if empty:
    print('BUG: %d of 12 evaluate_js ran in /later before it had its title and body' % empty)
    sys.exit(1)
print('OK')
