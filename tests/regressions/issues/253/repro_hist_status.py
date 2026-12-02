import json, sys
sys.path.insert(0, 'tests/compare')
from mcp_client import Server
import siteserver
site = siteserver.Site()
s = Server(['target/release/browser-control-mcp', '--headless', '--browser', 'firefox'])
try:
    s.call('navigate', {'url': site.url('/basic.html')}, timeout=60)
    s.call('navigate', {'url': site.url('/second.html')}, timeout=60)
    r = s.call('navigate', {'history': 'back'}, timeout=60)
    print(r.text.strip())
    body = json.loads(r.text[r.text.find('{'):r.text.rfind('}') + 1])
    if body.get('status') != 200:
        print('BUG: history back reply has no status (got %r)' % body.get('status'))
        sys.exit(1)
    print('OK')
finally:
    s.close(); site.stop()
