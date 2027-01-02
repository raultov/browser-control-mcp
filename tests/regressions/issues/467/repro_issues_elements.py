"""get_issues on a page reloaded some times: does it still name the element the issue is about?"""
import re, sys, time
from urllib.parse import urlencode
sys.path.insert(0, "tests/compare")
from mcp_client import Server
from siteserver import Site

label = "<label id=lost for=nothing>of no field</label>"
site = Site()
# Chrome 159 reports the label of this page once per load when the page has a frame.
html = "<title>t</title>" + label + "<iframe src='%s'></iframe>" % site.other_origin("/second.html")
s = Server(["target/release/browser-control-mcp", "--headless"])
named = {}
try:
    r = s.call("navigate", {"url": site.url("/page?" + urlencode({"html": html}))})
    assert not r.is_error, r.text
    for load in range(1, 14):
        time.sleep(0.3)
        text = s.call("get_issues").text
        count = re.search(r"FormLabelForMatchesNonExistingIdError, for(?: \[x(\d+)\])?", text)
        named[load] = "elements: #lost" in text
        print(f"load {load}: reports {count and (count[1] or 1)}, element named: {named[load]}", "" if named[load] else "| " + text.strip().replace("\n", " | ")[:200])
        s.call("reload")
finally:
    s.close()
    site.stop()
lost = [load for load, ok in named.items() if not ok]
print(f"BUG: the element is not named from load {lost[0]} on, though it is in the page" if named[1] and lost else "OK")
sys.exit(1 if named[1] and lost else 0)
