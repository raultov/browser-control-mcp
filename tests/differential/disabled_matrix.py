"""Every way a form control is disabled, and the tools that look at it, on
one browser.

A control is disabled by its own attribute or by an ancestor `<fieldset
disabled>`, but the `disabled` property tells only the first: upload_file
gave a file to an input its fieldset disables (#364), and snapshot did not
mark such a control `[disabled]`, nor its select's options. Here each tool
must take a control for disabled exactly when the page's own
`matches(':disabled')` does: snapshot marks it, click_element, fill_input
and upload_file refuse it, and audit_page leaves it out of target-size.

Usage (from the repository root):
    python3 -I tests/differential/disabled_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only way]
Exits 1 when a cell fails.
"""

import argparse
import json
import os
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402

# Small and close together, so target-size lists those it counts.
CONTROLS = ("<button id=button aria-label=c-button {own} style='width: 10px; height: 10px; padding: 0'></button>"
            "<button id=near aria-label=near style='width: 10px; height: 10px; padding: 0'></button>"
            "<input id=text aria-label=c-text {own}>"
            "<select id=select aria-label=c-select {own}><option>one</option><option>two</option></select>"
            "<input type=file id=file aria-label=c-file {own}>")

# Each way: the page's body.
WAYS = {
    "enabled": CONTROLS.format(own=""),
    "own-attribute": CONTROLS.format(own="disabled"),
    "fieldset": "<fieldset disabled>%s</fieldset>" % CONTROLS.format(own=""),
    "outer-fieldset": "<fieldset disabled><fieldset><div>%s</div></fieldset></fieldset>" % CONTROLS.format(own=""),
    "legend-of-fieldset": "<fieldset disabled><legend>%s</legend></fieldset>" % CONTROLS.format(own=""),
    "second-legend": "<fieldset disabled><legend>x</legend><legend>%s</legend></fieldset>" % CONTROLS.format(own=""),
    "enabled-fieldset": "<fieldset>%s</fieldset>" % CONTROLS.format(own=""),
}


def serve():
    """Each way's page at /<way>, on 127.0.0.1 and a free port."""
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            page = ("<!doctype html><html lang=en><head><title>t</title><link rel=icon href=data:,></head><body>%s"
                    "</body></html>" % WAYS.get(self.path.strip("/"), "")).encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(page)))
            self.end_headers()
            self.wfile.write(page)

    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd


def small_targets(server):
    """The elements audit_page's target-size lists."""
    reply = server.call("audit_page", {"categories": ["accessibility"]})
    audit = json.loads(reply.text[reply.text.index("{"):])
    return [json.dumps(e) for f in audit.get("failed", []) if f.get("id") == "target-size"
            for e in f.get("elements", [])]


def run_way(server, base, way, upload):
    """The failed checks of `way`, empty when it holds."""
    server.call("navigate", {"url": "%s/%s" % (base, way)})
    asked = server.call("evaluate_js", {"expression": "document.getElementById('button').matches(':disabled')"})
    disabled = json.loads(asked.text)["value"]
    failed = []
    lines = server.call("snapshot", {}).text.splitlines()
    for name in ("c-button", "c-text", "c-select", "c-file"):
        line = next((l for l in lines if '"%s"' % name in l), "no line")
        if ("[disabled]" in line) != disabled:
            failed.append("snapshot: %s" % line.strip())
    option = next((l for l in lines if 'option "two"' in l), "no line")
    if ("[disabled]" in option) != disabled:
        failed.append("snapshot: %s" % option.strip())
    if any("#button" in e for e in small_targets(server)) == disabled:
        failed.append("audit_page's target-size %s #button" % ("counts" if disabled else "leaves out"))
    for tool, args in (("click_element", {"selector": "#button"}),
                       ("fill_input", {"selector": "#text", "text": "x"}),
                       ("fill_input", {"selector": "#select", "text": "two"}),
                       ("upload_file", {"selector": "#file", "paths": [upload]})):
        reply = server.call(tool, args)
        if reply.is_error != disabled or (disabled and "disabled" not in reply.text):
            failed.append("%s %s: %s" % (tool, args["selector"], reply.short(120)))
    return failed


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a way")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    # A file of the repository: snap Firefox does not see the temp directory.
    upload = os.path.join(ROOT, "Cargo.toml")
    command = [args.bin, "--browser", args.browser, "--tool-groups", "files,perf", "--upload-root", ROOT]
    command += [] if args.visible else ["--headless"]
    httpd = serve()
    base = "http://127.0.0.1:%d" % httpd.server_port
    server = Server(command, timeout=120)
    failures = count = 0
    try:
        for way in WAYS:
            if args.only and args.only != way:
                continue
            count += 1
            try:
                failed = run_way(server, base, way, upload)
            except Exception as error:  # a cell that cannot run is a failure
                failed = [str(error)[:220]]
            failures += bool(failed)
            print("%s %-20s %s" % ("FAIL" if failed else "PASS", way, "; ".join(failed)), flush=True)
    finally:
        server.close()
        httpd.shutdown()
    print("Disabled matrix (%s): %d cells, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
