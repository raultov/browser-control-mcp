"""emulate network_throttling: a page left for another origin while a fetch of it is in flight."""
import sys, threading
sys.path.insert(0, 'tests/compare')
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from mcp_client import Server

PAGE = b'<!doctype html><link rel=icon href="data:,"><title>t</title><script>onload = () => fetch("/data")</script><h1>hello</h1>'


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(PAGE)))
        self.send_header('Cache-Control', 'no-store')
        self.end_headers()
        self.wfile.write(PAGE)

    def log_message(self, *args):
        pass


web = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
web.daemon_threads = True
threading.Thread(target=web.serve_forever, daemon=True).start()
site = 'http://127.0.0.1:%d' % web.server_port
other = 'http://localhost:%d' % web.server_port
took = {}
for browser in ('chrome', 'firefox'):
    s = Server(['target/release/browser-control-mcp', '--headless', '--browser', browser, '--tool-groups', 'emulation'], timeout=90)
    s.call('navigate', {'url': 'about:blank'})
    print(browser, 'emulate:', 'isError' if s.call('emulate', {'network_throttling': 'fast-3g'}).is_error else 'ok')
    s.call('navigate', {'url': site + '/one'})
    r = s.call('navigate', {'url': other + '/two'})
    took[browser] = r.ms
    print(browser, 'navigate to /two of another origin: %d ms, isError %s' % (r.ms, r.is_error), '| "had not fired `load`" in the reply:', 'had not fired `load`' in r.text)
    r = s.call('evaluate_js', {'expression': "await (await fetch('/three')).text(); 'done'", 'timeout_ms': 8000})
    print(browser, 'then a fetch of the page: %d ms,' % r.ms, r.short(90))
    if took[browser] > 15000:
        s.call('emulate', {'network_throttling': 'fast-3g'})
        print(browser, 'the same emulate given again, then navigate: %d ms' % s.call('navigate', {'url': site + '/four'}).ms)
    s.close()
if took['firefox'] > 15000 > took['chrome']:
    print('BUG: on Firefox the throttled tab gets no more answers from the network')
    sys.exit(1)
print('OK')
