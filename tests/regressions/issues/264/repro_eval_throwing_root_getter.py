import json, sys
sys.path.insert(0, "tests/compare")
from mcp_client import Server

CASES = {
    "error, stack getter throws": "(()=>{const e=new Error('m');Object.defineProperty(e,'stack',{get(){throw new Error('st')}});return e})()",
    "map, size getter throws": "(()=>{class M extends Map{get size(){throw new Error('sz')}};return new M([[1,2]])})()",
    "control: error, stack getter returns": "(()=>{const e=new Error('m');Object.defineProperty(e,'stack',{get(){return 'S'}});return e})()",
}
args = ["target/release/browser-control-mcp", "--headless"] + sys.argv[1:]
s = Server(args, timeout=60)
bad = False
try:
    for name, expr in CASES.items():
        r = s.call("evaluate_js", {"expression": expr})
        reply = json.loads(r.text[r.text.index("{"):])
        print(name, "->", r.is_error, json.dumps(reply))
        if r.is_error or reply.get("value") is None:
            bad = True
    if bad:
        print("BUG: evaluate_js returns value null (no preview) when a getter it reads at the root throws")
    sys.exit(1 if bad else 0)
finally:
    s.close()
