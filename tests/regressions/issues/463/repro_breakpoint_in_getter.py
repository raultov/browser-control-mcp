import sys, threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
sys.path.insert(0, 'tests/compare')
from mcp_client import Server

PAGE = b"""<!doctype html><title>p</title><link rel=icon href='data:,'><script>
customElements.define('x-t', class extends HTMLElement { get disabled() {
  return true;
} });
</script><x-t role=checkbox>a</x-t><button id=go>Go</button>"""


class Page(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(PAGE)))
        self.end_headers()
        self.wfile.write(PAGE)


web = ThreadingHTTPServer(('127.0.0.1', 0), Page)
threading.Thread(target=web.serve_forever, daemon=True).start()
url = f'http://127.0.0.1:{web.server_address[1]}/'
bad = False
for browser in sys.argv[1:] or ['chrome', 'firefox']:
    s = Server(['target/release/browser-control-mcp', '--browser', browser, '--headless',
                '--tool-groups', 'debug'], timeout=60)
    s.call('navigate', {'url': url})
    s.call('set_breakpoint', {'url': url, 'line_number': 2})
    r = s.call('click_element', {'selector': '#go', 'report_changes': True})
    paused = not s.call('call_stack').is_error
    wrong = paused and 'does not get the pointer' in r.text
    bad |= wrong
    print('BUG' if wrong else 'ok', browser, 'click:', 'error' if r.is_error else 'success', '| page paused:', paused, '|', r.short(330))
    s.close()
sys.exit(1 if bad else 0)
