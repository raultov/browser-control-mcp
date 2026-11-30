"""get_css_styles: Chrome gives a rule's @supports at-rule with its condition,
Firefox gives a bare '@supports'."""
import json, sys, threading
sys.path.insert(0, 'tests/compare')
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler
from mcp_client import Server

PAGE = (b"<!doctype html><title>css</title><style>\n"
        b"@supports (display: grid) { .box { display: block } }\n"
        b"@media (min-width: 10px) { .box { color: red } }\n"
        b"</style><div class='box' id='b'>B</div>")


class H(BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(PAGE)))
        self.end_headers()
        self.wfile.write(PAGE)

    def log_message(self, *a):
        pass


httpd = ThreadingHTTPServer(('127.0.0.1', 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
at = {}
for browser in ('chrome', 'firefox'):
    s = Server(['target/release/browser-control-mcp', '--headless'] + (['--browser', 'firefox'] if browser == 'firefox' else []))
    s.call('navigate', {'url': 'http://127.0.0.1:%d/' % httpd.server_address[1]})
    t = s.call('get_css_styles', {'selector': '#b'}).text
    s.close()
    rules = json.loads(t[t.index('{'):]).get('matched', [])
    at[browser] = [a for r in rules for a in r.get('at_rules', [])]
    print(browser, 'at_rules:', at[browser])
if '@supports (display: grid)' in at['chrome'] and '@supports (display: grid)' not in at['firefox']:
    print('BUG: Firefox drops the @supports condition')
    sys.exit(1)
print('OK')
