"""total_blocking_time_ms of a page whose main thread is idle while its worker, or another tab, is busy."""
import json, sys, threading, time
sys.path.insert(0, 'tests/compare')
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from mcp_client import Server

BUSY = "setInterval(() => { const end = performance.now() + 300; while (performance.now() < end); }, 1000)"
OBSERVE = ("window.blocked = 0; new PerformanceObserver(l => l.getEntries().forEach(e => blocked += e.duration - 50))"
           ".observe({type: 'longtask'});")
BODIES = {
    '/worker': ('text/html', "<!doctype html><title>w</title><h1>w</h1><script>%s new Worker('/w.js')</script>" % OBSERVE),
    '/w.js': ('text/javascript', BUSY),
    '/quiet': ('text/html', "<!doctype html><title>q</title><h1>q</h1><script>%s</script>" % OBSERVE),
    '/busy': ('text/html', "<!doctype html><title>b</title><h1>b</h1><script>%s</script>" % BUSY),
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
wrong = []


def measure(case, tab):
    time.sleep(1)
    s.call('evaluate_js', {'tab_id': tab, 'expression': 'blocked = 0'})
    r = s.call('profile_page_performance', {'tab_id': tab, 'duration_ms': 4000})
    told = json.loads(r.text)['total_blocking_time_ms']
    seen = json.loads(s.call('evaluate_js', {'tab_id': tab, 'expression': 'blocked'}).text)['value']
    print('%s: total_blocking_time_ms %.0f, long tasks of the page itself (longtask observer) %.0f ms' % (case, told, seen))
    if told > seen + 100:
        wrong.append(case)


def tab(path, **more):
    return json.loads(s.call('open_tab', {'url': site + path, **more}).text)['tab_id']


quiet = tab('/quiet')
measure('idle page', quiet)
other = tab('/busy', background=True)
measure('idle page, another tab busy', quiet)
s.call('close_tab', {'tab_id': other})
measure('idle page, its worker busy', tab('/worker'))
s.close()
if wrong:
    print('BUG: blocking time of other threads given as the page\'s: ' + '; '.join(wrong))
    sys.exit(1)
print('OK')
