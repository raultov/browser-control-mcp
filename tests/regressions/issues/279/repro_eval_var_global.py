import sys, json
sys.path.insert(0, 'tests/compare')
from mcp_client import Server

s = Server(['target/release/browser-control-mcp', '--headless'] + sys.argv[1:], timeout=60)
try:
    first = s.call('evaluate_js', {'expression': 'var gvMixed = 41; const k1 = 1; gvMixed + k1'})
    after = s.call('evaluate_js', {'expression': "typeof gvMixed === 'undefined' ? 'missing' : gvMixed"})
    print('first call:', first.short())
    print('next call reads the var:', after.short())
    if json.loads(after.text).get('value') != 41:
        print('BUG: a var declared beside a top-level const did not stay global')
        sys.exit(1)
finally:
    s.close()
