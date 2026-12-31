import json, sys, threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
sys.path.insert(0, 'tests/compare')
from mcp_client import Server

# Chrome, or Firefox with the argument "firefox". One page, each time with another global of its own in a classic script.
OWN = {
    '': '',
    'scrollY': "let scrollY = window.scrollY; addEventListener('scroll', () => { scrollY = window.scrollY; });",
    'scrollBy': 'function scrollBy(step) { window.called = 1; }',
    'scrollTo': 'function scrollTo(section) { window.called = 1; }',
    'Map': 'class Map {}',
    'Event': 'window.Event = {fire() {}, listen() {}};',
}
PAGE = '''<!doctype html><title>shop</title><link rel=icon href="data:,"><style>body { height: 5000px }</style>
<button>Buy</button> <input id=mail aria-label=Mail> <p id=far style="position: absolute; top: 3000px">Far</p><script>%s</script>'''

class H(BaseHTTPRequestHandler):
    def do_GET(self):
        body = (PAGE % OWN[self.path[1:]]).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def log_message(self, *a):
        pass

site = ThreadingHTTPServer(('127.0.0.1', 0), H)
threading.Thread(target=site.serve_forever, daemon=True).start()
browser = 'firefox' if 'firefox' in sys.argv else 'chrome'
s = Server(['target/release/browser-control-mcp', '--headless', '--browser', browser])

def value(code):
    return json.loads(s.call('evaluate_js', {'expression': code}).text)['value']

wrong = 0
for name in OWN:
    s.call('navigate', {'url': 'http://127.0.0.1:%d/%s' % (site.server_address[1], name)})
    found = []
    r = s.call('snapshot', {})
    if r.is_error or 'button "Buy"' not in r.text:
        found.append('snapshot: ' + r.short(80))
    r = s.call('fill_input', {'selector': '#mail', 'text': 'a@b.c'})
    if r.is_error:
        found.append('fill_input: %s (the field has %r)' % (r.short(80), value('document.getElementById("mail").value')))
    r = s.call('scroll', {'y': 500})
    there = value('document.scrollingElement.scrollTop')
    if there != 500 or not r.text.startswith('Successfully'):
        found.append('scroll by 500: "%s", the page is at %s' % (r.short(28), there))
    s.call('capture_screenshot', {'selector': '#far'})
    after = value('document.scrollingElement.scrollTop')
    if after != there:
        found.append('capture_screenshot: the page is left at %s' % after)
    if value('window.called || 0'):
        found.append("the page's function was called")
    print('%s, %s: %s' % (browser, 'a global %s of the page' % name if name else 'no global of its own', '; '.join(found) or 'right'))
    wrong += bool(found)
s.close()
print('GLOBALS OF THE PAGE READ' if wrong else 'as it should')
sys.exit(1 if wrong else 0)
