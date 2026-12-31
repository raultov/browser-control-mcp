import json, sys, threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
sys.path.insert(0, 'tests/compare')
from mcp_client import Server

# Chrome, or Firefox with the argument "firefox". A carousel of two slides as wide as the page, which snaps to them.
# The second has a button at each of these places, in percent of its width.
PLACES = (5, 25, 45, 65, 85)
PAGE = ('<!doctype html><title>shop</title><link rel=icon href="data:,"><style>'
        '.slides { display: flex; overflow-x: auto; scroll-snap-type: x mandatory }'
        '.slides > section { flex: 0 0 100%; height: 300px; position: relative; scroll-snap-align: start }'
        'button { position: absolute; top: 100px; width: 100px }</style>'
        '<div class=slides><section>Offers</section><section>'
        + ''.join('<button id=b%d style="left: %d%%">Buy</button>' % (at, at) for at in PLACES) + '</section></div>').encode()

class H(BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(PAGE)))
        self.end_headers()
        self.wfile.write(PAGE)
    def log_message(self, *a):
        pass

site = ThreadingHTTPServer(('127.0.0.1', 0), H)
threading.Thread(target=site.serve_forever, daemon=True).start()
browser = 'firefox' if 'firefox' in sys.argv else 'chrome'
s = Server(['target/release/browser-control-mcp', '--headless', '--browser', browser])
SHOWN = "(({left, right}) => right > 0 && left < innerWidth)(document.getElementById('b%d').getBoundingClientRect())"

missed = []
for at in PLACES:
    told = {}
    for tool in ('scroll', 'click_element'):
        s.call('navigate', {'url': 'http://127.0.0.1:%d/' % site.server_address[1]})
        r = s.call(tool, {'selector': '#b%d' % at})
        shown = json.loads(s.call('evaluate_js', {'expression': SHOWN % at}).text)['value']
        told[tool] = '%s: %s, "%s"' % (tool, 'shown' if shown else 'NOT SHOWN', r.text.splitlines()[0][:78])
        if tool == 'scroll' and not shown:
            missed.append(at)
    print('%s, a button at %d %% of the slide: %s; %s' % (browser, at, told['scroll'], told['click_element']))
s.close()
print('NOT BROUGHT INTO VIEW' if missed else 'as it should')
sys.exit(1 if missed else 0)
