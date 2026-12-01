import sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
sys.path.insert(0, "tests/compare")
from mcp_client import Server

FILES = {"/p.js": (b"window.go = function () {\n  let local = 41;\n  local++;\n  return local;\n};\n", "text/javascript"),
         "/p.html": (b"<!doctype html><script src=/p.js></script>", "text/html")}


class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        body, ct = FILES.get(self.path, (b"", "text/plain"))
        self.send_response(200 if body else 404)
        self.send_header("Content-Type", ct)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


httpd = ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
base = f"http://127.0.0.1:{httpd.server_address[1]}"
s = Server(["target/release/browser-control-mcp", "--headless", "--tool-groups", "debug"])
try:
    s.call("navigate", {"url": base + "/p.html"})
    print("not paused:", s.call("evaluate_js", {"expression": "await Promise.resolve(5)"}).short())
    s.call("set_breakpoint", {"url": base + "/p.js", "line_number": 2})
    s.call("evaluate_js", {"expression": "setTimeout(()=>go(),50); 1"})
    time.sleep(0.5)
    print("call_stack:", s.call("call_stack").short(60))
    r = s.call("evaluate_js", {"expression": "await Promise.resolve(5)"}, timeout=30)
    print("paused:", r.is_error, r.short())
    s.call("resume")
finally:
    s.close()
if "SyntaxError" in r.text:
    print("BUG: top-level await is a SyntaxError while paused")
    sys.exit(1)
