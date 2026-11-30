"""get_network_logs on Firefox: an EventSource the page closed after its
response is listed as a plain '=> 200 OK', without 'canceled by the page'
(Chrome: '=> 200 OK, canceled by the page [EventSource]')."""
import sys, threading, time
sys.path.insert(0, 'tests/compare')
from http.server import ThreadingHTTPServer
from mcp_client import Server
import siteserver


class H(siteserver.Handler):
    def do_GET(self):
        if self.path.startswith('/sse'):
            self.send_response(200)
            self.send_header('Content-Type', 'text/event-stream')
            self.end_headers()
            try:
                for _ in range(20):
                    self.wfile.write(b'data: hi\n\n'); self.wfile.flush(); time.sleep(0.5)
            except OSError:
                pass
            self.close_connection = True
            return
        return super().do_GET()

    def log_error(self, *a):
        pass


httpd = ThreadingHTTPServer(('127.0.0.1', 0), H)
httpd.daemon_threads = True
threading.Thread(target=httpd.serve_forever, daemon=True).start()
base = 'http://127.0.0.1:%d' % httpd.server_address[1]
lines = {}
for browser in ('chrome', 'firefox'):
    s = Server(['target/release/browser-control-mcp', '--headless'] + (['--browser', 'firefox'] if browser == 'firefox' else []))
    s.call('navigate', {'url': base + '/basic.html'})
    s.call('evaluate_js', {'expression': "const es=new EventSource('/sse'); es.onmessage=()=>{es.close(); window.__closed=true}; 'go'"})
    time.sleep(4)
    closed = s.call('evaluate_js', {'expression': 'window.__closed === true'}).text
    logs = s.call('get_network_logs', {}).text
    s.close()
    lines[browser] = [l for l in logs.splitlines() if '/sse' in l]
    print(browser, 'page closed it:', '"value": true' in closed, '| line:', lines[browser])
if lines['chrome'] and 'canceled by the page' in lines['chrome'][0] and not any('canceled by the page' in l for l in lines['firefox']):
    print('BUG: Firefox lists the closed EventSource without "canceled by the page"')
    sys.exit(1)
print('OK')
