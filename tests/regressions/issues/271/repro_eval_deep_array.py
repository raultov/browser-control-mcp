import json, sys, threading
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler
sys.path.insert(0, "tests/compare")
from mcp_client import Server

DEPTHS = [int(a) for a in sys.argv[1:] if a.isdigit()] or [100, 128]
EXTRA = [a for a in sys.argv[1:] if not a.isdigit()]


class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        body = b"<p>deep</p>"
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


httpd = ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
s = Server(["target/release/browser-control-mcp", "--headless"] + EXTRA, timeout=60)
bad = False
try:
    s.call("navigate", {"url": f"http://127.0.0.1:{httpd.server_address[1]}/"})
    for d in DEPTHS:
        x = "(()=>{let a=[7];for(let i=1;i<%d;i++)a=[a];return a})()" % d
        want = json.loads(json.loads(s.call("evaluate_js", {"expression": "JSON.stringify(" + x + ")"}).text)["value"])
        r = s.call("evaluate_js", {"expression": x})
        got = json.loads(r.text).get("value") if not r.is_error else None
        ok = got == want
        print(f"depth {d}: {'ok' if ok else 'WRONG'} isError={r.is_error} {r.ms} ms reply={r.short(200)}")
        if not ok:
            bad = True
            print(f"BUG: evaluate_js of a {d}-deep array does not return what JSON.stringify gives")
    print("1+1:", s.call("evaluate_js", {"expression": "1+1"}).short())
finally:
    s.close()
sys.exit(1 if bad else 0)
