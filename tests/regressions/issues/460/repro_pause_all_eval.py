import sys, threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
sys.path.insert(0, 'tests/compare')
from mcp_client import Server

BODY = b"<!doctype html><title>p</title><link rel=icon href='data:,'><p>no script here</p>"


class Page(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(BODY)))
        self.end_headers()
        self.wfile.write(BODY)


web = ThreadingHTTPServer(('127.0.0.1', 0), Page)
threading.Thread(target=web.serve_forever, daemon=True).start()
bad = False
for browser in sys.argv[1:] or ['chrome', 'firefox']:
    s = Server(['target/release/browser-control-mcp', '--browser', browser, '--headless',
                '--tool-groups', 'debug'], timeout=60)
    s.call('navigate', {'url': f'http://127.0.0.1:{web.server_address[1]}/'})
    for state in ('none', 'all'):
        s.call('pause_on_exceptions', {'state': state})
        r = s.call('evaluate_js', {'expression': '[1, 2]'})
        stack = s.call('call_stack').text
        paused = '"reason": "exception"' in stack
        bad |= paused
        print('BUG' if paused else 'ok', browser, 'state', state, '| evaluate_js [1, 2]:',
              'error' if r.is_error else 'success', r.short(200), '| paused by an exception:', paused)
        if paused:
            print('   ', ' '.join(stack.split())[:420])
        for _ in range(9):
            if 'was not paused' in s.call('resume').text:
                break
    s.close()
sys.exit(1 if bad else 0)
