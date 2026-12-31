"""profile_page_performance with action 'reload' on a page whose reload is held by an alert."""
import sys, threading
sys.path.insert(0, 'tests/compare')
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from mcp_client import Server

PAGE = b"""<!doctype html><title>t</title>
<script>if (sessionStorage.n) alert('qa-blocker'); sessionStorage.n = 1</script><h1>hello</h1>"""


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(PAGE)))
        self.end_headers()
        self.wfile.write(PAGE)

    def log_message(self, *args):
        pass


web = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
web.daemon_threads = True
threading.Thread(target=web.serve_forever, daemon=True).start()
s = Server(['target/release/browser-control-mcp', '--headless', '--tool-groups', 'perf'], timeout=60)
s.call('navigate', {'url': 'http://127.0.0.1:%d/' % web.server_port})
r = s.call('profile_page_performance', {'action': 'reload', 'duration_ms': 1000})
print('isError:', r.is_error, '\n' + r.text)
dialog = s.call('handle_dialog', {'accept': True})
print('handle_dialog:', dialog.short())
s.close()
if dialog.is_error or 'qa-blocker' not in dialog.text:
    print('INCONCLUSIVE: no dialog was open')
    sys.exit(2)
if 'dialog' in r.text.lower() or 'qa-blocker' in r.text:
    print('OK: the reply names the dialog')
    sys.exit(0)
print('BUG: the alert held the reload, and the reply does not name it' +
      ("; it says to use action 'reload', which was used" if "use action 'reload'" in r.text else ''))
sys.exit(1)
