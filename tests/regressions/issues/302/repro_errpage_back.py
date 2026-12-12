import sys, json, socket
sys.path.insert(0, 'tests/compare')
from mcp_client import Server

sock = socket.socket(); sock.bind(('127.0.0.1', 0)); closed = sock.getsockname()[1]; sock.close()
browser = sys.argv[1] if len(sys.argv) > 1 else 'chrome'
s = Server(['target/release/browser-control-mcp', '--headless', '--browser', browser], timeout=60)
try:
    opened = s.call('open_tab', {'url': 'http://127.0.0.1:%d/b' % closed})
    back = s.call('navigate', {'history': 'back'})
    href = json.loads(s.call('evaluate_js', {'expression': 'location.href'}).text)['value']
    print('open_tab: %s' % opened.text.strip())
    print('navigate back isError=%s: %s' % (back.is_error, back.text.strip().splitlines()[0]))
    print('location.href after back: %s' % href)
    sys.exit(1 if href == 'about:blank' or "There is no previous page" not in back.text else 0)
finally:
    s.close()
