"""--host ::1 without --port: the default instance should launch a Chrome of its own."""
import glob, os, sys, tempfile, threading, time
sys.path.insert(0, 'tests/compare')
from mcp_client import Server

seen = set()
stop = threading.Event()


def ports():
    """The port each Chrome started now says it opened (DevToolsActivePort in its profile)."""
    while not stop.is_set():
        for path in glob.glob(os.path.join(tempfile.gettempdir(), 'cdp-browser-lite-*', 'DevToolsActivePort')):
            try:
                if os.path.getmtime(path) >= began:
                    seen.add(open(path).read().split()[0])
            except (OSError, IndexError):
                pass
        time.sleep(0.1)


answers = {}
for host in ('127.0.0.1', '::1'):
    began = time.time()
    seen.clear()
    stop.clear()
    watch = threading.Thread(target=ports)
    watch.start()
    s = Server(['target/release/browser-control-mcp', '--headless', '--host', host], timeout=60)
    r = s.call('navigate', {'url': 'about:blank'})
    stop.set()
    watch.join()
    s.close()
    answers[host] = r
    print('--host', host, '| navigate isError', r.is_error, 'after %d ms |' % r.ms, r.short(130) if r.is_error else 'ok',
          '| DevTools port the Chrome opened:', sorted(seen))
if answers['::1'].is_error and '::1' not in answers['::1'].text and not answers['127.0.0.1'].is_error:
    print('BUG: with --host ::1 no Chrome can be launched, and the error does not name the host')
    sys.exit(1)
print('OK')
