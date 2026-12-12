import os, sys, threading, time
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "tests", "compare"))
from mcp_client import Server

BTN = (b"<style>body{margin:0}button{width:100vw;height:100vh}</style><button id=b>b</button>"
       b"<script>b.onclick=e=>console.log('clicked-frame '+e.clientX+','+e.clientY)</script>")

def top(port):
    # An iframe of another origin (localhost) inside the open shadow root of a custom element.
    return (f"<!doctype html><style>body{{margin:0}}</style><my-w style=\"display:block;width:300px;height:150px\"></my-w>"
            f"<script>document.onclick=()=>console.log('top-click');"
            f"customElements.define('my-w',class extends HTMLElement{{constructor(){{super();"
            f"this.attachShadow({{mode:'open'}}).innerHTML='<iframe src=\"http://localhost:{port}/btn.html\" "
            f"style=\"border:0;width:300px;height:150px;display:block\"></iframe>'}}}});</script>").encode()

class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass
    def do_GET(self):
        body = BTN if self.path.startswith("/btn.html") else top(self.server.server_address[1])
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

httpd = ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
port = httpd.server_address[1]
browser = sys.argv[1] if len(sys.argv) > 1 else "firefox"
s = Server(["target/release/browser-control-mcp", "--headless", "--browser", browser], timeout=60)
try:
    s.call("navigate", {"url": f"http://127.0.0.1:{port}/pc.html"})
    time.sleep(1)
    s.call("get_console_logs", {"clear": True})
    print("click:", s.call("click_element", {"x": 150, "y": 75}).short(200))
    time.sleep(0.5)
    logs = s.call("get_console_logs", {}).text
    lines = [l for l in logs.splitlines() if l.startswith("[")]
    print("console:", lines)
    ok = any("clicked-frame" in l for l in lines) and not any("top-click" in l for l in lines)
    if not ok:
        print("BUG: the click over the frame in a shadow root did not reach the frame")
finally:
    s.close()
sys.exit(0 if ok else 1)
