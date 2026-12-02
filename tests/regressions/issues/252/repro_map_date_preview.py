import sys
sys.path.insert(0, 'tests/compare')
from mcp_client import Server
import siteserver
site = siteserver.Site()
s = Server(['target/release/browser-control-mcp', '--headless'])
try:
    s.call('navigate', {'url': site.url('/basic.html')}, timeout=60)
    r = s.call('evaluate_js', {'expression': "new Map([['when', new Date(0)]])"})
    print('Map with a Date:', ' '.join(r.text.split()))
    u = s.call('evaluate_js', {'expression': "new Set([new URL('http://a.test/x')])"})
    print('Set with a URL:', ' '.join(u.text.split()))
finally:
    s.close(); site.stop()
if '1970-01-01T00:00:00.000Z' not in r.text:
    print('BUG: the Date inside the Map is previewed as {}')
    sys.exit(1)
print('OK')
