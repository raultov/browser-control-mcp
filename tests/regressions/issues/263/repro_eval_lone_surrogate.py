import sys
sys.path.insert(0, "tests/compare")
from mcp_client import Server

s = Server(["target/release/browser-control-mcp", "--headless"], timeout=60)
try:
    ok = s.call("evaluate_js", {"expression": "'ok'"})
    r = s.call("evaluate_js", {"expression": "'a\\ud800b'"})
    after = s.call("evaluate_js", {"expression": "1+1"})
    print("control:", ok.is_error, ok.short())
    print("lone surrogate:", r.is_error, r.short(300))
    print("1+1 after:", after.is_error, after.short())
    bad = r.is_error or "a" not in r.text
    if bad:
        print("BUG: evaluate_js of a string with a lone surrogate fails")
    sys.exit(1 if bad else 0)
finally:
    s.close()
