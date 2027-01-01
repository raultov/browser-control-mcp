"""A form with a field named like each property of a form, on one browser.

A form's field takes the place of the form's own property of its name: in
`<form><input name="children">`, `form.children` is the input. A script that
reads such a property of a form reads the field. audit_page counted no
sibling with a field named `children`, so its selector named another field
than its ref, and snapshot marked a form `[disabled]` or left it out as inert
(#410). The 37 names tried then were not all: with `childNodes` snapshot left
out what the form held, and with `localName` it failed (#462).

Here everything on the page of document_names_matrix.py, and on its frames, is
in a form with a field for each property a form has, as the browser lists them,
and each tool must answer as with fields of other names: of what the form holds,
of the form itself, of one that is edited and dragged, and of a form as a value.

Usage (from the repository root):
    python3 -I tests/differential/form_names_matrix.py [--browser chrome|firefox]
        [--bin target/debug/browser-control-mcp] [--only field:tool] [--names]
With --names, a tool that answers something else is tried with each name
alone, to say which one does it. Exits 1 when a cell fails.
"""

import json
import os
import re
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from document_names_matrix import TOOLS, Page, run  # noqa: E402

# Every property of a form, those of its prototypes included.
PROPERTIES = """(() => { const names = new Set();
for (let of = document.createElement("form"); of; of = Object.getPrototypeOf(of)) Object.getOwnPropertyNames(of).forEach(name => names.add(name));
return [...names].filter(name => /^\\w+$/.test(name)).sort(); })()"""

# A form that is edited and dragged, one that is the first thing in a closed shadow
# root (the page's scripts are asked for the root by it), then one that stays open to
# the end of the page and holds the rest of it, with a field and a button audit_page
# names by where they are. Each has the fields.
FORMS = """<form id=editor class=edited role=textbox aria-label=editor contenteditable draggable=true tabindex=0 style="height: 40px">%(fields)swords</form>
<div><template shadowrootmode=closed><form>%(fields)s<button type=button>in a closed form</button></form></template></div>
<form id=form class=whole aria-label=form onsubmit="return false">%(fields)s<div><input class=unnamed><button type=button></button></div>"""


def fields(_, names, which, __):
    """The forms of a page: each name has its field, or one of another name as long."""
    given = {"all": names, "plain": ["z" * len(name) for name in names]}.get(which, [which])
    return FORMS % {"fields": "".join("<input type=hidden name=%s>" % name for name in given)}


class Forms(Page):
    """What the tools answer of the forms themselves."""

    def told(self, tool, **args):
        """A reply that is an error on the plain page too."""
        reply = self.server.call(tool, args)
        return reply.is_error, reply.text.replace(self.query, "QUERY")

    def the_form(self):
        """Each tool that is given a selector, on the form that holds the page."""
        told = [self.call(tool, selector="#form", **more) for tool, more in (
            ("wait_for", {"timeout_ms": 1500}), ("scroll", {}), ("hover", {}), ("click_element", {}), ("click_element", {"report_changes": True}),
            ("get_css_styles", {"properties": ["display"], "include_user_agent": True}), ("snapshot", {"depth": 2}), ("capture_screenshot", {}))]
        told.append(self.told("fill_input", selector="#form", text="typed"))
        told.append(self.told("press_key", selector="#form", key="x"))
        told.append(self.told("upload_file", selector="#form", paths=[os.path.abspath(__file__)]))
        return told + [self.told("fill_form", fields=[{"selector": "#form", "value": "typed"}])]

    def a_change_in_the_form(self):
        """What a click changes there, as report_changes lists it."""
        self.value("void (b.onclick = () => { set.textContent = 'changed by the click'; })")
        told = self.call("click_element", selector="#b", report_changes=True)
        if self.which == "plain" and "changed by the click" not in told:
            raise RuntimeError("no change is listed: " + told[:200])
        return told

    def an_edited_form(self):
        """One the focus goes to, and the text."""
        told = [self.call("hover", selector="#editor"), self.call("click_element", selector="#editor")]
        told += [self.call("fill_input", selector="#editor", text="typed"), self.call("press_key", selector="#editor", key="x")]
        told.append(self.call("fill_input", selector="#editor", text=" after", append=True))
        text = "Object.getOwnPropertyDescriptor(Node.prototype, 'textContent').get.call(editor)"
        return told + [self.value(text), self.value("document.activeElement === editor")]

    def a_dragged_form(self):
        return self.call("drag", **{"from": "#editor", "to": "#to"}) + str(self.value("window.dropped"))

    def selectors_of_audit_page(self):
        """What each selector it gives names: the element whose opening tag is beside it."""
        text = self.call("audit_page")
        audit = json.JSONDecoder().raw_decode(text[text.index("{"):])[0]
        failed = [(check["id"], element) for check in audit["failed"] for element in check["elements"] if "selector" in element]
        opening = "(() => { const el = document.querySelector(%s); return el && el.outerHTML.slice(0, el.outerHTML.indexOf('>') + 1); })()"
        named = [(check, element["selector"], element["snippet"], self.value(opening % json.dumps(element["selector"])))
                 for check, element in failed if ">>>" not in element["selector"]]
        wrong = [one for one in named if not one[3] or not one[3].startswith(one[2].rstrip("…"))]
        if self.which == "plain" and (wrong or len(named) < 3):
            raise RuntimeError("the selectors are not as thought: %s" % (wrong or named))
        return named, wrong

    def sizes_of_images(self):
        """What the insights say of the file of an image, which the page's scripts are asked for, on a page where
        another is in a form with one of the names alone (with all of them, one hid what another did): `localName`,
        or with --names each."""
        self.value("""(() => { const canvas = document.createElement('canvas'), one = document.createElement('form');
canvas.width = canvas.height = 1000; one.innerHTML = '<input type=hidden name=%s><img>';
window.big = document.createElement('img'); big.width = big.height = 50; big.srcset = canvas.toDataURL() + ' 2x';
b.before(one, big); return 1; })()""" % {"plain": "z" * 9, "all": "localName"}.get(self.which, self.which))
        until = time.monotonic() + 5
        while not self.value("big.complete && big.naturalWidth") and time.monotonic() < until:
            time.sleep(0.02)
        sizes = re.findall(r'"natural_px": \[\s*(\d+),\s*(\d+)', self.call("profile_page_performance", insights=True, duration_ms=100))
        if self.which == "plain" and sizes != [("1000", "1000")]:
            raise RuntimeError("the image's file is not told: %s" % sizes)
        return sizes

    def a_form_as_a_value(self):
        """As the page's code gives it, and as its console has it."""
        self.server.call("get_console_logs", {"clear": True})
        self.value("console.log(form, [editor])")
        return self.call("evaluate_js", expression="form"), self.call("evaluate_js", expression="({form, list: [editor]})"), self.call("get_console_logs")


def main():
    ours = ["the form", "a change in the form", "an edited form", "a dragged form", "selectors of audit_page", "sizes of images",
            "a form as a value"]
    browser, names, count, failures = run([({"field": None}, PROPERTIES)], TOOLS + ours, Forms, fields)
    print("Form names matrix (%s): %d properties, %d cells, %d failure(s)" % (browser, len(names["field"]), count, failures))
    return 1 if failures or not count else 0


if __name__ == "__main__":
    sys.exit(main())
