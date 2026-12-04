import sys, threading
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler
sys.path.insert(0, "tests/compare")
from mcp_client import Server

PAGE = ("<button>OutsideBtn</button><div id=host></div><script>"
        "const r=document.getElementById('host').attachShadow({mode:'open'});"
        "r.innerHTML='<dialog id=sd><button>ShadowDlgBtn</button></dialog>';"
        "r.getElementById('sd').showModal();</script>")


class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        body = PAGE.encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


httpd = ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
args = ["target/release/browser-control-mcp", "--headless"] + sys.argv[1:]
s = Server(args, timeout=60)
try:
    s.call("navigate", {"url": f"http://127.0.0.1:{httpd.server_address[1]}/"})
    m = s.call("evaluate_js", {"expression": "document.getElementById('host').shadowRoot.getElementById('sd').matches(':modal')"})
    print("dialog is modal:", m.short())
    r = s.call("snapshot", {})
    print(r.text)
    bad = "[modal]" in r.text and "OutsideBtn" in r.text
    if bad:
        print("BUG: snapshot lists OutsideBtn while a modal dialog (in a shadow root) is open")
    sys.exit(1 if bad else 0)
finally:
    s.close()
