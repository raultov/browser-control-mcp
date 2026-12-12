import sys, json
sys.path.insert(0, 'tests/compare')
from mcp_client import Server

C = "const ok = await Promise.resolve(true); if (ok) { 'yes' } else { 'no' }"
s = Server(['target/release/browser-control-mcp', '--headless'] + sys.argv[1:], timeout=60)
try:
    oracle = s.call('evaluate_js', {'expression': "await (async () => { const ok = await Promise.resolve(true); return eval(" + json.dumps("if (ok) { 'yes' } else { 'no' }") + ") })()"})
    tool = s.call('evaluate_js', {'expression': C})
    print('browser eval of the same statements:', oracle.short())
    print('evaluate_js:', tool.is_error, tool.short())
    if json.loads(oracle.text).get('value') == 'yes' and json.loads(tool.text).get('value') != 'yes':
        print("BUG: evaluate_js does not return the last statement's value")
        sys.exit(1)
finally:
    s.close()
