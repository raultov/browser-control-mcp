import sys, time, json, socket, shutil, subprocess, tempfile, threading, urllib.request
sys.path.insert(0, 'tests/compare')
from mcp_client import Server
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler


class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        body = (b"<script>console.log('early-log');fetch('/api/early')</script>"
                if self.path == '/early.html' else b'ok')
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)


httpd = ThreadingHTTPServer(('127.0.0.1', 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
page = 'http://127.0.0.1:%d/early.html' % httpd.server_address[1]
sock = socket.socket(); sock.bind(('127.0.0.1', 0)); cdp = sock.getsockname()[1]; sock.close()
profile = tempfile.mkdtemp()
chrome = subprocess.Popen([shutil.which('google-chrome') or shutil.which('chromium'), '--headless=new',
                           '--remote-debugging-port=%d' % cdp, '--user-data-dir=' + profile,
                           '--no-first-run', '--no-default-browser-check', page],
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
try:
    for _ in range(100):
        try:
            if any('early.html' in t['url'] for t in json.loads(urllib.request.urlopen('http://127.0.0.1:%d/json/list' % cdp).read())):
                break
        except OSError:
            pass
        time.sleep(0.2)
    time.sleep(1)
    s = Server(['target/release/browser-control-mcp', '--port', str(cdp)], timeout=60)
    try:
        console = s.call('get_console_logs', {}).text
        network = s.call('get_network_logs', {}).text
    finally:
        s.close()
    print('get_console_logs (first call):', console)
    print('get_network_logs (second call):', network)
    missed = 'early-log' in console and '/api/early' not in network and 'Note:' not in network
    sys.exit(1 if missed else 0)
finally:
    chrome.kill(); chrome.wait()
    shutil.rmtree(profile, ignore_errors=True)
