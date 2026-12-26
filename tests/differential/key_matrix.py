"""Every key of a US keyboard that types a character, with and without
Shift, on one browser.

`press_key` names a key by its character, and each browser is told it its
own way: Chrome the DOM `key`, the `code` and the text, Firefox the
character alone, whose key it finds itself. On Chrome `Shift+a` typed `a`,
and `/` had no `code` (#402), as had 32 of the 95 characters. Here each
character is pressed in a field alone, with Shift, and with Control and
Shift: the page must get what the keyboard gives (`KEYS`), and the field the
character typed, or nothing for the shortcut.

Usage (from the repository root):
    python3 -I tests/differential/key_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only character]
Exits 1 when a cell fails.
"""

import argparse
import json
import os
import string
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tests", "compare"))

from mcp_client import Server  # noqa: E402

PAGE = b"""<!doctype html><title>keys</title><link rel=icon href=data:,><input id=i><script>
const i = document.getElementById('i');
i.addEventListener('keydown', e => { if (!['Shift', 'Control'].includes(e.key)) got = [e.key, e.code, e.shiftKey]; });
</script>"""

# A US keyboard, as printed on it: each key's `code`, what it types and what
# it types with Shift.
KEYS = [("Key" + upper, lower, upper) for lower, upper in zip(string.ascii_lowercase, string.ascii_uppercase)]
KEYS += [("Digit" + digit, digit, shifted) for digit, shifted in zip("1234567890", "!@#$%^&*()")]
KEYS += [("Backquote", "`", "~"), ("Minus", "-", "_"), ("Equal", "=", "+"), ("BracketLeft", "[", "{"),
         ("BracketRight", "]", "}"), ("Backslash", "\\", "|"), ("Semicolon", ";", ":"), ("Quote", "'", '"'),
         ("Comma", ",", "<"), ("Period", ".", ">"), ("Slash", "/", "?"), ("Space", " ", " ")]


def serve():
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(PAGE)))
            self.end_headers()
            self.wfile.write(PAGE)

    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd


def press(server, character, held):
    """What the field holds and the page got once `character` is pressed."""
    server.call("evaluate_js", {"expression": "i.value = ''; got = null; 1"})
    name = "Space" if character == " " else character
    reply = server.call("press_key", {"key": name, "modifiers": held, "selector": "#i"})
    if reply.is_error:
        return reply.short(160)
    return json.loads(server.call("evaluate_js", {"expression": "[i.value, ...(got || [])]"}).text)["value"]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser", default="chrome", choices=["chrome", "firefox"])
    parser.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "browser-control-mcp"))
    parser.add_argument("--only", help="a character")
    parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    httpd = serve()
    server = Server([args.bin, "--browser", args.browser] + ([] if args.visible else ["--headless"]), timeout=120)
    failures = count = 0
    try:
        server.call("navigate", {"url": "http://127.0.0.1:%d/" % httpd.server_port})
        for code, plain, shifted in KEYS:
            for character in dict.fromkeys((plain, shifted)):
                if args.only and args.only != character:
                    continue
                count += 1
                failed = []
                for held, wanted in (([], [character, character, code, False]),
                                     (["Shift"], [shifted, shifted, code, True]),
                                     (["Control", "Shift"], ["", shifted, code, True])):
                    got = press(server, character, held)
                    if got != wanted:
                        failed.append("%s: %s, not %s" % ("+".join(held + [character]), got, wanted))
                failures += bool(failed)
                print("%s %-4s %s" % ("FAIL" if failed else "PASS", character, "; ".join(failed)), flush=True)
    finally:
        server.close()
        httpd.shutdown()
    print("Key matrix (%s): %d characters, %d failure(s)" % (args.browser, count, failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
