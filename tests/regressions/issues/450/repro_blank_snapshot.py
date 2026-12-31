"""A click on a link to a server that answers after 3 s, then a snapshot: does it show the page that came?"""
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
    first = s.call('snapshot')
    second = s.call('snapshot')
    s.close()
    blank = not first.is_error and '/later' in first.text and 'heading "Later"' not in first.text
    empty += blank
    print('round %d: snapshot after %d ms, isError %s, %s | the next one: %s' % (
        round_ + 1, first.ms, first.is_error, 'EMPTY: ' + first.short(120) if blank else 'shows the page',
        'shows the page' if 'heading "Later"' in second.text else second.short(120)), flush=True)
if empty:
    print('BUG: %d of 12 snapshots succeeded with /later and nothing of its content' % empty)
    sys.exit(1)
print('OK')
