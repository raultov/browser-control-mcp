import sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
sys.path.insert(0, "tests/compare")
from mcp_client import Server

INNER = b"""<!doctype html><style>body{margin:0}</style><button id="ib" style="width:200px;height:100px">in</button>
<script>ib.onclick=()=>parent.postMessage('inner-click','*')</script>"""


class H(BaseHTTPRequestHandler):
    def do_GET(self):
        port = self.server.server_port
        if self.path.startswith("/inner"):
            body = INNER
        else:
            host = "localhost" if "cross" in self.path else "127.0.0.1"
            body = ("""<!doctype html><style>body{margin:0}</style>
<iframe src="http://%s:%d/inner.html" style="position:fixed;left:0;top:0;width:200px;height:100px;border:0"></iframe>
<script>window.got=[];addEventListener('message',e=>got.push('frame:'+e.data));document.addEventListener('click',()=>got.push('top-document click'));</script>"""
                    % (host, port)).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *a):
        pass


httpd = ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
browser = sys.argv[1] if len(sys.argv) > 1 else "firefox"
results = {}
s = Server(["target/release/browser-control-mcp", "--headless", "--browser", browser], timeout=60)
try:
    for case in ("same", "cross"):
        s.call("navigate", {"url": "http://127.0.0.1:%d/%s.html" % (httpd.server_port, case)})
        time.sleep(1)
        r = s.call("click_element", {"x": 100, "y": 50})
        time.sleep(1)
        got = s.call("evaluate_js", {"expression": "JSON.stringify(got)"})
        results[case] = got.text
        print(case, "origin iframe:", r.short(90), "->", got.short(120))
finally:
    s.close()
    httpd.shutdown()
if "inner-click" not in results["cross"]:
    print("BUG: a point click over an iframe of another origin did not reach the frame's button")
    sys.exit(1)
