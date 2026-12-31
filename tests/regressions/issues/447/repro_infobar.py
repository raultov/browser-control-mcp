"""--enable-automation: is the infobar shown? It takes height from the page (Linux: reads /proc)."""
import json, os, re, subprocess, sys, tempfile, threading
sys.path.insert(0, 'tests/compare')
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from mcp_client import Server

PAGE = b"""<!doctype html><title>t</title><body><script>
setTimeout(() => { document.body.textContent = 'height=' + innerHeight }, 1500)</script>"""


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
url = 'http://127.0.0.1:%d/' % web.server_port


def chrome_of(profile):
    """The command line of the Chrome that runs on `profile`."""
    for pid in filter(str.isdigit, os.listdir('/proc')):
        try:
            line = re.split('[\0 ]', open('/proc/%s/cmdline' % pid).read().strip('\0 '))  # Chrome may join them with spaces
        except OSError:
            continue
        if '--user-data-dir=' + profile in line and '--type=' not in ' '.join(line):
            return line


def height(*flags):
    s = Server(['target/release/browser-control-mcp', '--headless', '--window-size', '1200x900', *flags], timeout=60)
    s.call('navigate', {'url': url})
    s.call('wait_for', {'text': 'height='})
    text = json.loads(s.call('evaluate_js', {'expression': 'document.body.textContent'}).text)['value']
    profile = json.loads(s.call('list_instances').text)[0]['profile_dir']
    line = chrome_of(profile)
    s.close()
    return int(text.split('=')[1]), line


without, _ = height()
shown, line = height('--enable-automation')
switches = [a for a in line if a in ('--enable-automation', '--disable-infobars')]
with tempfile.TemporaryDirectory() as profile:
    out = subprocess.run([line[0], '--headless=new', '--no-first-run', '--password-store=basic', '--window-size=1200,900',
                          '--user-data-dir=' + profile, '--virtual-time-budget=5000', '--enable-automation',
                          '--dump-dom', url], capture_output=True, text=True, timeout=60).stdout
found = re.search(r'height=(\d+)', out.split('</script>')[-1])
bar = int(found.group(1)) if found else None
print('height of the page, server without the flag:   ', without)
print('height of the page, server --enable-automation:', shown, '| switches of its Chrome:', switches)
print('height of the page, the same Chrome started with --enable-automation alone:', bar)
if bar is None or bar >= without:
    print('INCONCLUSIVE: this Chrome shows no infobar in headless mode')
    sys.exit(2)
if shown == without:
    print('BUG: --enable-automation shows no infobar' + (': --disable-infobars is passed with it' if len(switches) > 1 else ''))
    sys.exit(1)
print('OK')
