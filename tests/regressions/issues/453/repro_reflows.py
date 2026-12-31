"""forced_reflows of a page without any script while another tab forces layouts."""
import json, sys, threading, time
sys.path.insert(0, 'tests/compare')
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from mcp_client import Server

BODIES = {
    '/quiet': ('text/html', '<!doctype html><title>q</title><h1>q</h1>'),
    '/other': ('text/html', '<!doctype html><title>o</title>' + '<p>some text here</p>' * 1500 +
               '<script src="/other-thrash.js"></script>'),
    '/other-thrash.js': ('text/javascript', """function otherThrash() {
  for (let i = 0; i < 40; i++) { document.body.style.width = (500 + i) + 'px'; document.body.offsetHeight; }
}
setInterval(otherThrash, 700);
"""),
}


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        kind, body = BODIES.get(self.path, ('text/plain', ''))
        self.send_response(200)
        self.send_header('Content-Type', kind)
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body.encode())

    def log_message(self, *args):
        pass


web = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
web.daemon_threads = True
threading.Thread(target=web.serve_forever, daemon=True).start()
site = 'http://127.0.0.1:%d' % web.server_port
s = Server(['target/release/browser-control-mcp', '--headless', '--tool-groups', 'perf'], timeout=60)


def tab(path, **more):
    return json.loads(s.call('open_tab', {'url': site + path, **more}).text)['tab_id']


def insights():
    found = json.loads(s.call('profile_page_performance', {'tab_id': quiet, 'duration_ms': 3000, 'insights': True}).text)
    found = found['insights']
    print(json.dumps({'forced_reflows': found['forced_reflows'], 'findings': found.get('findings')}, indent=1))
    return json.dumps(found)


quiet = tab('/quiet')
print('the page alone:')
insights()
tab('/other', background=True)
time.sleep(1)
print('the page, with /other open in another tab:')
found = insights()
s.close()
if '/other-thrash.js' in found:
    print('BUG: the script of another tab is given as what forces layouts in this page')
    sys.exit(1)
print('OK')
