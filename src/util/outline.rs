//! The page outline behind `snapshot` and `find_in_snapshot`: the
//! elements an agent acts on, with an approximate accessibility role,
//! accessible name, states and a ref (`e12`) that every selector argument
//! accepts. It is computed in the page with the same JavaScript on every
//! browser, so both answer the same outline and refs resolve the same way
//! (`js::RESOLVE`).
//!
//! One line per element with a role, indented under its nearest such
//! ancestor, following the rendered tree: open shadow roots, slots and
//! same-origin iframes included, hidden elements left out. Elements without
//! a role are transparent; their text becomes `text:` lines. Layout tables
//! (no headers, no role) are transparent too, and a cell is named by its
//! content only when that content is plain text, folded into the name, so
//! no text is printed twice. A `clickable` (a handler or a pointer cursor,
//! no role) that holds interactive elements lists them instead of being a
//! leaf named from its whole text. `<video>` and `<audio>` are leaves with
//! their playback state, but a decorative video (autoplay, muted, loop, no
//! controls, no label) is left out (#166).

use super::js::{NATIVE, RESOLVE, string_literal};
use serde_json::Value;

/// Most characters `snapshot` returns: a large page would flood the agent
/// (`find_in_snapshot` searches the whole outline instead).
pub const SNAPSHOT_MAX_CHARS: usize = 50_000;

/// Most characters of outline `report_changes` compares
/// ([`changes_read`]): ten snapshots' worth, so the change a click made
/// on a page too long for one snapshot is still found, and two reads stay
/// a bounded reply.
pub const CHANGES_MAX_CHARS: usize = 500_000;

/// Most characters of outline `find_in_snapshot` searches (in the page).
pub const FIND_MAX_CHARS: usize = 2_000_000;

/// Most matches `find_in_snapshot` shows.
pub const FIND_MAX_MATCHES: usize = 20;

/// Most options of a native `<select>` that `snapshot` lists (a country
/// list has ~250): then a line says how many more.
pub const SNAPSHOT_MAX_OPTIONS: usize = 25;

/// Most options of a `<select>` an outline searched by `find_in_snapshot`
/// lists: all of them, in practice.
pub const FIND_MAX_OPTIONS: usize = 10_000;

/// How much of a page an outline holds: how many characters, and how many
/// options of each native `<select>`. A search keeps its options however
/// few characters are left for a frame (#412: they told a search from a
/// snapshot, so a frame at the end of a very long page lost its options
/// past the 25th).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Most characters.
    pub chars: usize,
    /// Most options of a native `<select>`.
    pub options: usize,
}

/// What `snapshot` returns at most.
pub const SNAPSHOT_LIMITS: Limits = Limits {
    chars: SNAPSHOT_MAX_CHARS,
    options: SNAPSHOT_MAX_OPTIONS,
};

/// What `find_in_snapshot` searches at most.
pub const FIND_LIMITS: Limits = Limits {
    chars: FIND_MAX_CHARS,
    options: FIND_MAX_OPTIONS,
};

/// Deepest level walked when no `depth` is given.
const MAX_DEPTH: u32 = 1000;

/// What the outline and the page audit (`handler::audit`) share, declared
/// at the top of their snippets ([`element_helpers`]), after [`NATIVE`]: `refOf(el)`, an
/// element's ref, kept in the top window's map (the one `js::RESOLVE`
/// reads), the same for an element across outlines and audits while it is
/// in the page (entries of removed elements are dropped), numbered above
/// `refFloor`, and `refCount()`, the highest number given so far;
/// `nameOf(el, role)`, its accessible name
/// (approximate: aria-labelledby, aria-label, labels, alt, an input
/// button's value, the content for roles named by it, a tree item's own
/// text without its nested items', title, placeholder);
/// `labelsOf(el)`, its `<label>`s, from one map per root built once per
/// call (`el.labels` scanned the whole document for each element:
/// ISSUE-104); and the text helpers `clean`, `cut`, `textOf` (with the text slotted
/// into a shadow tree, which `innerText` misses)
/// and `idText`, the text of the elements an attribute such as
/// `aria-labelledby` names, each as it is named itself
/// (`referencedText`, walked as the accessible-name computation walks a
/// node such an attribute names, `textAlternative`: each node's
/// aria-label, an image's alt, an input button's value, a field's value
/// or selected options, else its content with the CSS generated text,
/// then its title; the hidden content counts when the element named is
/// hidden itself. #322: the alt of an image named nothing, as an image
/// has no text; #326: neither did a label hidden by `visibility: hidden`,
/// whose `innerText` is empty, nor a text field). A name from an
/// element's content or its `<label>`s is walked the same way
/// (`contentText`, without the element named, which a label holds): #329,
/// `innerText` has no CSS generated text and no open shadow root, so an
/// icon button named by `::before` had no name. `name_matrix.py` holds
/// the names to the browser's. `headingLevel(el)`: a native heading's
/// level as the browser computes it where it has `:heading()`, which
/// `headingoffset` and `headingreset` change (up to 9), else its tag's
/// (#339: an `<h1>` in a `<section headingoffset=1>` is a level 2 heading
/// on Firefox 162, and `heading-order` listed a level skipped that was
/// not; `heading_matrix.py`).
const ELEMENT_HELPERS: &str = concat!(
    super::js::slice_text!(),
    "\n",
    r#"const refsKey = Symbol.for('browser-control-mcp.refs'), refKey = Symbol.for('browser-control-mcp.ref');
const countKey = Symbol.for('browser-control-mcp.ref-count');
if (!(window[countKey] >= refFloor)) window[countKey] = refFloor;
const refCount = () => window[countKey];
const refs = window[refsKey] || (window[refsKey] = new Map());
for (const [ref, weak] of refs) { const known = weak.deref(); if (!known || !known.isConnected) refs.delete(ref); }
const refOf = el => {
    const known = el[refKey];
    if (known && refs.has(known) && refs.get(known).deref() === el) return known;
    window[countKey] = (window[countKey] || 0) + 1;
    const ref = 'e' + window[countKey];
    el[refKey] = ref; refs.set(ref, new WeakRef(el));
    return ref;
};
const clean = text => (text || '').replace(/\s+/g, ' ').trim();
const cut = (text, max) => text.length > max ? bcmSlice(text, 0, max - 1) + '…' : text;
const headingSelector = (() => { try { return CSS.supports('selector(:heading(1))'); } catch (e) { return false; } })();
const headingLevel = el => {
    const tag = Number(el.tagName[1]);
    if (!headingSelector) return tag;
    try {
        if (el.matches(':heading(' + tag + ')')) return tag;
        for (let n = 1; n <= 9; n++) if (el.matches(':heading(' + n + ')')) return n;
    } catch (e) {}
    return tag;
};
const FROM_CONTENT = new Set(['button', 'link', 'heading', 'tab', 'menuitem', 'menuitemcheckbox', 'menuitemradio',
    'option', 'switch', 'clickable', 'checkbox', 'radio']);
const flatText = node => {
    if (node.nodeType === 3) return node.data;
    if (node.nodeType !== 1 || ['SCRIPT', 'STYLE', 'TEMPLATE'].includes(tagOf(node))) return '';
    return flatChildren(node, host => host.shadowRoot).map(flatText).join(' ');
};
const textOf = el => clean(el.innerText !== undefined ? el.innerText : el.textContent)
    || (el.querySelector && el.querySelector('slot') ? clean(flatText(el)) : '');
const TEXT_INPUTS = new Set(['text', 'search', 'email', 'tel', 'url', 'number']);
const valueText = el => {
    const role = (el.getAttribute('role') || '').trim().split(/\s+/)[0];
    if (tagOf(el) === 'TEXTAREA' || (tagOf(el) === 'INPUT' && TEXT_INPUTS.has(el.type))) return el.value;
    if (tagOf(el) === 'INPUT' && el.type === 'range') return el.getAttribute('aria-valuetext') || el.value;
    if (tagOf(el) === 'SELECT') return Array.from(el.selectedOptions).map(o => o.label).join(' ');
    if (role === 'listbox') return Array.from(el.querySelectorAll('[role=option][aria-selected=true]')).map(o => o.textContent).join(' ');
    if (['slider', 'spinbutton', 'scrollbar'].includes(role)) return el.getAttribute('aria-valuetext') || el.getAttribute('aria-valuenow') || '';
    return null;
};
const pseudoText = (el, which) => {
    const content = styleOf(el, which).content || '';
    const shown = content.includes(' / ') ? content.slice(content.lastIndexOf(' / ')) : content;
    return (shown.match(/"(?:[^"\\]|\\.)*"|attr\(\s*([\w-]+)\s*\)/g) || [])
        .map(s => s[0] === '"' ? s.slice(1, -1).replace(/\\(.)/g, '$1') : el.getAttribute(s.slice(5, -1).trim()) || '').join('');
};
const transformed = (text, style) => style.textTransform === 'uppercase' ? text.toUpperCase()
    : style.textTransform === 'lowercase' ? text.toLowerCase()
    : style.textTransform === 'capitalize' ? text.replace(/(^|\s)(\p{L})/gu, (_, space, letter) => space + letter.toUpperCase()) : text;
const textAlternative = (node, root, hiddenToo, named) => {
    if (node.nodeType === 3) {
        const style = node.parentElement && styleOf(node.parentElement);
        return !style ? node.data : hiddenToo || style.visibility === 'visible' ? transformed(node.data, style) : '';
    }
    if (node.nodeType !== 1 || node === named || ['SCRIPT', 'STYLE', 'TEMPLATE', 'NOSCRIPT'].includes(tagOf(node))) return '';
    if (node !== root && !hiddenToo && (node.getAttribute('aria-hidden') === 'true' || styleOf(node).display === 'none')) return '';
    const label = clean(node.getAttribute('aria-label')); if (label) return label;
    if (tagOf(node) === 'IMG' || tagOf(node) === 'AREA' || (tagOf(node) === 'INPUT' && node.type === 'image')) return node.getAttribute('alt') || node.getAttribute('title') || '';
    if (tagOf(node) === 'INPUT' && ['button', 'submit', 'reset'].includes(node.type)) return node.value || { submit: 'Submit', reset: 'Reset' }[node.type] || '';
    const value = valueText(node); if (value !== null) return value;
    if (node.tagName.toLowerCase() === 'svg') { const title = Array.from(node.children).find(c => c.tagName.toLowerCase() === 'title'); return title ? title.textContent : ''; }
    if (tagOf(node) === 'BR') return ' ';
    const spaced = child => child.nodeType === 1 && !['inline', 'contents', 'none'].includes(styleOf(child).display);
    const children = flatChildren(node, host => host.shadowRoot), generated = which => hiddenToo || hidesContents(node) ? '' : pseudoText(node, which);
    const parts = (hiddenToo ? children : shownChildren(node, children))
        .map(child => { const text = textAlternative(child, root, hiddenToo, named); return spaced(child) ? ' ' + text + ' ' : text; });
    const text = generated('::before') + parts.join('') + generated('::after');
    return clean(text) ? text : node.getAttribute('title') || '';
};
const unrendered = el => styleOf(el).display !== 'contents'
    && !(el.checkVisibility ? el.checkVisibility({ visibilityProperty: true }) : el.getClientRects().length > 0);
const referencedText = el => inHiddenContents(el) ? '' : clean(textAlternative(el, el, unrendered(el)));
const contentText = (el, named) => clean(textAlternative(el, el, false, named));
const idText = (el, attribute) => {
    const byId = native(el.getRootNode(), 'getElementById'), ids = el.getAttribute(attribute);
    if (!ids || !byId) return '';
    return clean(ids.split(/\s+/).map(id => byId(id)).filter(Boolean).map(referencedText).join(' '));
};
const ownText = el => {
    const parts = [];
    const take = node => {
        if (node.nodeType === 3) { parts.push(node.data); return; }
        if (node.nodeType !== 1 || ['SCRIPT', 'STYLE', 'TEMPLATE'].includes(tagOf(node))) return;
        const nested = (node.getAttribute('role') || '').trim().split(/\s+/)[0];
        if (['group', 'tree', 'treeitem'].includes(nested) || (!nested && (tagOf(node) === 'UL' || tagOf(node) === 'OL'))) return;
        node.childNodes.forEach(take);
    };
    el.childNodes.forEach(take);
    return clean(parts.join(' '));
};
const labelMaps = new WeakMap();
const labelsOf = el => {
    // A form-associated custom element has labels too, though it has no such property.
    if (!('labels' in el) && !el.localName.includes('-')) return [];
    const root = el.getRootNode();
    let map = labelMaps.get(root);
    if (!map) {
        map = new Map();
        for (const label of native(root, 'querySelectorAll')('label')) {
            const control = label.control;
            if (control) map.set(control, (map.get(control) || []).concat(label));
        }
        labelMaps.set(root, map);
    }
    return map.get(el) || [];
};
const nameOf = (el, role) => {
    const named = idText(el, 'aria-labelledby'); if (named) return named;
    const label = clean(el.getAttribute('aria-label')); if (label) return label;
    const labels = labelsOf(el); if (labels.length) { const named = clean(labels.map(label => inHiddenContents(label) ? '' : contentText(label, el)).join(' ')); if (named) return named; }
    if (tagOf(el) === 'IMG' || tagOf(el) === 'AREA' || (tagOf(el) === 'INPUT' && el.type === 'image')) return clean(el.getAttribute('alt'));
    if (tagOf(el) === 'INPUT' && ['button', 'submit', 'reset'].includes(el.type)) return clean(el.value) || el.type;
    if (FROM_CONTENT.has(role)) { const named = contentText(el); if (named) return named; }
    if (role === 'treeitem') { const own = ownText(el); if (own) return own; }
    return clean(el.getAttribute('title') || el.getAttribute('placeholder'));
};"#
);

/// [`ELEMENT_HELPERS`], numbering new refs above `floor`, the highest
/// number the tab's documents gave (`handler::frames::TabRefs`): each
/// document's window counts from 0, and a ref of the page before (`e2`)
/// named an element of the next one (#261).
pub(crate) fn element_helpers(floor: u64) -> String {
    let composed = super::js::COMPOSED;
    format!("const refFloor = {floor};\n{composed}\n{ELEMENT_HELPERS}")
}

/// Declares `snippetOf(el)`: the opening tag of an element, its white space in
/// single spaces (150 characters at most). After `js::slice_text` and
/// `js::native`, and it names no global (`js::builtins`): `get_issues` runs it
/// among the scripts of a page too.
macro_rules! opening_tag {
    () => {
        "const snippetOf = el => { const outer = native(el, 'outerHTML') || '', end = outer.indexOf('>'); \
         const tag = (end > 0 ? outer.slice(0, end + 1) : outer).replace(/\\s+/g, ' ').trim(); \
         return tag.length > 150 ? bcmSlice(tag, 0, 149) + '…' : tag; };"
    };
}
pub(crate) use opening_tag;

/// An element's CSS selector and opening tag, declared after
/// [`ELEMENT_HELPERS`]: `selectorOf(el)`, the shortest id or `tag:nth-of-type`
/// path (at most 5 steps, `host >>> inner` across open shadow roots), and
/// `snippetOf(el)` ([`opening_tag`]). For `audit_page` and `get_issues`.
pub(crate) const ELEMENT_LOCATORS: &str = concat!(
    r#"const esc = text => window.CSS && CSS.escape ? CSS.escape(text) : text.replace(/[^\w-]/g, '\\$&');
const selectorOf = el => {
    const root = el.getRootNode(), all = native(root, 'querySelectorAll'), host = native(root, 'host'), parts = [];
    for (let node = el; node && node.nodeType === 1 && parts.length < 5; node = node.parentElement) {
        const id = node.getAttribute('id');
        if (id && all('#' + esc(id)).length === 1) { parts.unshift('#' + esc(id)); break; }
        const alike = other => other.localName === node.localName && other.namespaceURI === node.namespaceURI;
        let at = 1, others = false;
        for (let s = node.previousElementSibling; s; s = s.previousElementSibling) if (alike(s)) at++;
        for (let s = node.nextElementSibling; s && !others; s = s.nextElementSibling) others = alike(s);
        parts.unshift(node.localName + (at > 1 || others ? ':nth-of-type(' + at + ')' : ''));
    }
    return (host ? selectorOf(host) + ' >>> ' : '') + parts.join(' > ');
};
"#,
    opening_tag!()
);

/// The name of the function an outline asks an element with (`gives`, of
/// `given_by_the_page`), which tells it in a stack from the page's.
pub(crate) const ASKER: &str = "browserControlMcpAsksAnElement";

/// What an outline shows of an element that only the page's own scripts know:
/// a handler set as a property (`el.onclick = f`, #310; React sets one on each
/// element that has an `onClick`; an attribute's is seen by all), and the
/// states and the message a custom element's class gives it (`disabled`,
/// `checked`...). The snippets of the server run apart from those scripts
/// (`js::WORLD`). On Firefox they still see it, in the element's
/// `wrappedJSObject`; on Chrome they do not, so the server asks among the
/// page's scripts ([`given`]) and tells the outline ([`with_given`]). The two
/// worlds share no element, only the order the elements are in: they are told
/// by their places among all those of each document and shadow root, which both
/// go through alike (`everyRoot`). Declares that, `shadowOf(node)`, an
/// element's shadow root (the closed ones Chrome hands over too), and
/// `gives(el, what)`, nothing where the page's code throws (#461: a getter of
/// `onclick` that did failed the whole `snapshot` on Firefox, and on Chrome hid
/// the handlers of every other element; named [`ASKER`], as that pauses a page
/// Firefox debugs, #460). What tells the roots and the places is
/// the browser's for any element (`plain`), whatever its class has of its own.
/// It names no global, as a page may have its own.
macro_rules! given_by_the_page {
    () => {
        r#"const HANDLERS = ['click', 'drop', 'dragover'], STATES = ['disabled', 'required', 'checked', 'selected'], MESSAGE = 'validationMessage';
const gives = function browserControlMcpAsksAnElement(el, what) {
    try {
        if (HANDLERS.includes(what)) return typeof el['on' + what] === 'function' && !el.hasAttribute('on' + what);
        if (!native(el, 'localName', plain).includes('-')) return false;
        if (what === MESSAGE) return typeof el[what] === 'string' && el[what].slice(0, 500);
        return el[what] === true && (what !== 'checked' || ['checkbox', 'radio'].includes(el.type));
    } catch (e) { return false; }
};
const closedOf = node => typeof __bcm_closed_roots__ !== 'undefined' && __bcm_closed_roots__.get(node);
const shadowOf = node => node.shadowRoot || closedOf(node);
const plain = native(document, 'documentElement');
const everyRoot = () => {
    const roots = [];
    const go = root => {
        const inside = native(root, 'querySelectorAll')('*'); roots.push(inside);
        for (const el of inside) {
            const shadow = native(el, 'shadowRoot', plain) || closedOf(el); if (shadow) go(shadow);
            if (!['iframe', 'frame'].includes(native(el, 'localName', plain))) continue;
            let doc = null; try { doc = el.contentDocument; } catch (e) {}
            if (doc) go(doc);
        }
    };
    go(document);
    return roots;
};"#
    };
}

/// Asks the page's own scripts what they give its elements
/// ([`given_by_the_page`]): for each of its documents and shadow roots, how
/// many elements it has, then the place and what is given of each that has any,
/// `[3, [1, {"click": true}]]`.
pub(crate) fn given() -> String {
    let shared = given_by_the_page!();
    format!(
        "(() => {{ {NATIVE} {shared} const ALL = [...HANDLERS, ...STATES, MESSAGE]; \
         return everyRoot().map(inside => {{ const told = [inside.length]; \
         for (let i = 0; i < inside.length; i++) {{ let gave = null; \
             for (const what of native(inside[i], 'localName', plain).includes('-') ? ALL : HANDLERS) {{ \
                 const value = gives(inside[i], what); if (value) (gave = gave || {{}})[what] = value; }} \
             if (gave) told.push([i, gave]); }} \
         return told; }}); }})()"
    )
}

/// `expression`, an outline snippet, told what the page's scripts said
/// ([`given`]'s value), when they gave any element anything. It then answers
/// `moved` when the page's elements are no longer those they spoke of.
pub(crate) fn with_given(expression: &str, given: &Value) -> String {
    let mut roots = given.as_array().into_iter().flatten();
    match roots.any(|root| root.as_array().is_some_and(|told| told.len() > 1)) {
        true => {
            format!("(() => {{ const __bcm_given__ = {given}; return (\n{expression}\n); }})()")
        }
        false => expression.to_string(),
    }
}

/// Declares `outline(root, maxDepth, maxChars, maxOptions, noValues)`:
/// `{lines, truncated, foreign, moved}` for `root` (the document, or an element
/// and its subtree). A native `<select>` combobox lists its options under
/// it, at most `maxOptions` (its options have no box while it is closed,
/// so the walk would skip them). With `noValues` no field's value is read
/// ([`changes_read`]).
/// Elements with a role get a ref ([`ELEMENT_HELPERS`], declared before
/// it). An element hidden by its `visibility` alone gives no line and none
/// for its text, but each of its children is shown by its own (#335: a
/// `visibility: visible` button in a `visibility: hidden` parent was left
/// out). `foreign`
/// lists the refs of the iframes of another origin it could not read, so
/// the server can find each frame and outline it there (`handler::frames`),
/// none at the last level shown (#334: `depth: 0` showed a frame's "not
/// readable" line).
const OUTLINE: &str = concat!(
    given_by_the_page!(),
    "\n",
    r#"const outline = (root, maxDepth, maxChars, maxOptions, noValues) => {
    const lines = [], foreign = [];
    let size = 0, truncated = false, pending = '', pendingDepth = 0, moved = false;
    const told = typeof __bcm_given__ === 'undefined' ? null : new Map();
    if (told) {
        const roots = everyRoot(); moved = roots.length !== __bcm_given__.length;
        roots.forEach((inside, n) => {
            const [count, ...gave] = __bcm_given__[n] || [];
            if (count !== inside.length) { moved = true; return; }
            for (const [i, what] of gave) told.set(inside[i], what);
        });
    }
    const given = (el, what) => told ? (told.get(el) || {})[what] : gives(el.wrappedJSObject || el, what);
    const up = node => {
        const parent = flatParent(node);
        if (parent) return parent;
        const doc = node.parentNode, view = doc && native(doc, 'nodeType') === 9 ? native(doc, 'defaultView') : null;
        try { return view ? view.frameElement : null; } catch (e) { return null; }
    };
    const holds = (outer, node) => { for (let n = node; n; n = up(n)) if (n === outer) return true; return false; };
    const findModal = scope => {
        try { for (const root of [scope, ...rootsIn(scope, shadowOf)]) { const found = native(root, 'querySelector')('dialog:modal'); if (found) return found; } } catch (e) {}
        return null;
    };
    const modals = new Map();
    const modalOf = doc => { if (!modals.has(doc)) modals.set(doc, findModal(doc)); return modals.get(doc); };
    const outsideModal = node => {
        const modal = modalOf(node.ownerDocument);
        return !!modal && !holds(modal, node) && !(node.nodeType === 1 && holds(node, modal));
    };
    const inertFrom = el => { for (let n = el; n; n = up(n)) if (n.nodeType === 1 && n.inert === true) return true; return false; };
    const push = (depth, text) => {
        if (truncated) return;
        const line = '  '.repeat(depth) + '- ' + text;
        if (size + line.length + 1 > maxChars) { truncated = true; return; }
        size += line.length + 1; lines.push(line);
    };
    const flush = () => { if (pending) push(pendingDepth, 'text: ' + cut(pending, 300)); pending = ''; };
    const addText = (text, depth) => {
        const words = clean(text); if (!words) return;
        if (pending && depth !== pendingDepth) flush();
        pending = pending ? pending + ' ' + words : words; pendingDepth = depth;
    };
    const INPUTS = { button: 'button', submit: 'button', reset: 'button', image: 'button', file: 'button',
        checkbox: 'checkbox', radio: 'radio', range: 'slider', number: 'spinbutton', search: 'searchbox' };
    const TAGS = { BUTTON: 'button', SUMMARY: 'button', TEXTAREA: 'textbox', H1: 'heading', H2: 'heading',
        H3: 'heading', H4: 'heading', H5: 'heading', H6: 'heading', NAV: 'navigation', MAIN: 'main',
        FORM: 'form', DIALOG: 'dialog', PROGRESS: 'progressbar', METER: 'meter', UL: 'list', OL: 'list', LI: 'listitem', TABLE: 'table', TR: 'row',
        TD: 'cell', TH: 'columnheader', OPTION: 'option', IFRAME: 'iframe', FRAME: 'iframe',
        HEADER: 'banner', FOOTER: 'contentinfo', ASIDE: 'complementary', VIDEO: 'video', AUDIO: 'audio' };
    const firstRole = el => (el.getAttribute('role') || '').trim().split(/\s+/)[0];
    const SECTIONING = new Set(['ARTICLE', 'ASIDE', 'MAIN', 'NAV', 'SECTION']);
    const sectioned = el => { for (let n = flatParent(el); n; n = flatParent(n)) if (SECTIONING.has(tagOf(n))) return true; return false; };
    const SCOPED = { HEADER: 'sectionheader', FOOTER: 'sectionfooter' };
    const layoutTables = new Map();
    const layoutTable = table => {
        if (!table) return false;
        if (!layoutTables.has(table)) {
            const role = firstRole(table);
            const headed = table.caption || table.tHead || table.hasAttribute('summary')
                || Array.from(table.rows).some(row => Array.from(row.cells).some(cell => tagOf(cell) === 'TH'));
            layoutTables.set(table, role === 'presentation' || role === 'none' || (!role && !headed));
        }
        return layoutTables.get(table);
    };
    const draggable = el => el.getAttribute('draggable') === 'true';
    const gridOf = el => { const table = el.closest('table'), role = table ? firstRole(table) : ''; return role === 'grid' || role === 'treegrid'; };
    const LIVE = { alert: 'assertive', status: 'polite', log: 'polite' };
    const live = el => { const politeness = el.getAttribute('aria-live'); return politeness && politeness !== 'off' ? politeness : LIVE[firstRole(el)] || ''; };
    const MEDIA = new Set(['VIDEO', 'AUDIO']);
    const decorative = el => el.autoplay && el.muted && el.loop && !el.controls
        && !el.hasAttribute('aria-label') && !el.hasAttribute('aria-labelledby') && !el.hasAttribute('title');
    const mediaName = el => {
        const src = el.currentSrc || el.getAttribute('src') || '';
        if (!src || /^(data|blob):/i.test(src)) return '';
        const path = src.split(/[?#]/)[0], file = path.slice(path.lastIndexOf('/') + 1);
        try { return clean(decodeURIComponent(file)); } catch (e) { return clean(file); }
    };
    const seconds = t => (Math.round(t * 10) / 10).toFixed(1);
    const mediaStates = el => {
        const out = [el.ended ? '[ended]' : el.paused ? '[paused]' : '[playing]'];
        const flag = (on, state) => { if (on) out.push('[' + state + ']'); };
        flag(el.muted, 'muted'); flag(el.seeking, 'seeking'); flag(el.controls, 'controls');
        const stalled = !el.paused && matches(el, ':stalled');
        flag(!el.paused && !stalled && (el.readyState < 3 || matches(el, ':buffering')), 'buffering');
        flag(stalled, 'stalled');
        if (el.paused || el.ended) out.push('[time=' + seconds(el.currentTime) + (isFinite(el.duration) ? '/' + seconds(el.duration) : '') + ']');
        return out;
    };
    const handles = (el, event) => el.hasAttribute('on' + event) || el !== native(el.ownerDocument, 'body') && given(el, event);
    const roleOf = el => {
        const explicit = firstRole(el);
        if (explicit === 'presentation' || explicit === 'none') return null;
        if (explicit) return explicit;
        const tag = tagOf(el);
        if ((tag === 'TABLE' || tag === 'TR' || tag === 'TD') && layoutTable(tag === 'TABLE' ? el : el.closest('table'))) return null;
        if (tag === 'A' || tag === 'AREA') return el.hasAttribute('href') ? 'link' : null;
        if (tag === 'INPUT') return el.type === 'hidden' ? null : INPUTS[el.type] || 'textbox';
        if (tag === 'SELECT') return el.multiple || el.size > 1 ? 'listbox' : 'combobox';
        if (tag === 'IMG') return el.getAttribute('alt') === '' ? null : 'img';
        if (tag === 'VIDEO' && decorative(el)) return null;
        if (tag === 'TD' && gridOf(el)) return 'gridcell';
        if (SCOPED[tag] && sectioned(el)) return SCOPED[tag];
        if (TAGS[tag]) return TAGS[tag];
        if (el.isContentEditable && !(el.parentElement && el.parentElement.isContentEditable)) return 'textbox';
        if (live(el)) return 'generic';
        return handles(el, 'click') || el.hasAttribute('tabindex') && el.tabIndex >= 0
            || draggable(el) || handles(el, 'drop') || handles(el, 'dragover') ? 'clickable' : null;
    };
    const LEAF = new Set(['button', 'link', 'heading', 'textbox', 'searchbox', 'combobox', 'checkbox', 'radio',
        'img', 'slider', 'spinbutton', 'option', 'switch', 'tab', 'menuitem', 'menuitemcheckbox', 'menuitemradio', 'clickable',
        'progressbar', 'meter', 'video', 'audio']);
    const NAMED_BY_TEXT = new Set(['cell', 'columnheader', 'rowheader', 'gridcell']);
    const foldText = (at, depth, role) => {
        const own = lines.slice(at + 1), marker = '  '.repeat(depth + 1) + '- text: ';
        if (truncated || !own.length || !own.every(line => line.startsWith(marker))) return;
        const folded = own.map(line => line.slice(marker.length)).join(' ');
        if (folded.length > 100) return;
        const head = '  '.repeat(depth) + '- ' + role, line = head + ' ' + JSON.stringify(folded) + lines[at].slice(head.length);
        size += line.length - lines[at].length - own.reduce((n, l) => n + l.length + 1, 0);
        lines.splice(at, lines.length - at, line);
    };
    const dropText = (at, depth, text) => {
        const line = '  '.repeat(depth + 1) + '- text: ' + cut(text, 300), index = lines.indexOf(line, at + 1);
        if (index > at) { size -= line.length + 1; lines.splice(index, 1); }
    };
    const INTERACTIVE = 'a[href], button, input, select, textarea, summary, [role], [onclick], [tabindex], [contenteditable]';
    const matches = (el, selector) => { try { return el.matches(selector); } catch (e) { return false; } };
    const invalid = el => {
        const aria = el.getAttribute('aria-invalid');
        return aria === null || aria === 'false' ? matches(el, ':user-invalid') : true;
    };
    const REQUIRABLE = new Set(['checkbox', 'columnheader', 'combobox', 'gridcell', 'listbox', 'radiogroup', 'rowheader',
        'searchbox', 'spinbutton', 'switch', 'textbox', 'tree', 'treegrid']);
    const details = (el, role, name) => {
        const out = [], flag = (on, state) => { if (on) out.push('[' + state + ']'); };
        const box = el.type === 'checkbox' || el.type === 'radio';
        flag(box ? el.checked : given(el, 'checked') || el.getAttribute('aria-checked') === 'true', 'checked');
        flag(matches(el, ':disabled') || given(el, 'disabled') || el.getAttribute('aria-disabled') === 'true', 'disabled');
        flag(el.required === true || given(el, 'required') || el.getAttribute('aria-required') === 'true' && REQUIRABLE.has(role), 'required');
        flag(draggable(el), 'draggable');
        let why = '';
        if (invalid(el)) {
            why = idText(el, 'aria-errormessage') || idText(el, 'aria-describedby') || clean(el.validationMessage || given(el, MESSAGE) || '');
            out.push('[invalid]'); if (why) out.push('[error=' + JSON.stringify(cut(why, 100)) + ']');
        }
        const description = idText(el, 'aria-describedby') || clean(el.getAttribute('aria-description'));
        if (description && description !== why) out.push('[description=' + JSON.stringify(cut(description, 100)) + ']');
        const pressed = el.getAttribute('aria-pressed');
        if (['true', 'false', 'mixed'].includes(pressed)) out.push('[pressed=' + pressed + ']');
        const current = clean(el.getAttribute('aria-current'));
        if (current && current !== 'false') out.push('[current=' + cut(current, 20) + ']');
        const politeness = live(el);
        if (politeness) out.push('[live=' + politeness + ']');
        flag((role === 'option' && (el.selected || given(el, 'selected'))) || el.getAttribute('aria-selected') === 'true', 'selected');
        const summary = tagOf(el) === 'SUMMARY' && el.parentElement && tagOf(el.parentElement) === 'DETAILS' && !el.hasAttribute('aria-expanded');
        const expanded = summary ? (el.parentElement.open ? 'true' : 'false') : el.getAttribute('aria-expanded');
        if (expanded) out.push('[expanded=' + expanded + ']');
        flag(role === 'dialog' && el.matches(':modal'), 'modal');
        if (MEDIA.has(tagOf(el))) out.push(...mediaStates(el));
        if (role === 'heading') out.push('[level=' + (el.getAttribute('aria-level') || (/^H[1-6]$/.test(tagOf(el)) ? headingLevel(el) : '2')) + ']');
        if (role === 'link') out.push('[href=' + cut(el.getAttribute('href') || '', 120) + ']');
        const field = tagOf(el) === 'INPUT' || tagOf(el) === 'TEXTAREA';
        const placeholder = field ? clean(el.getAttribute('placeholder')) : '';
        if (placeholder && placeholder !== name) out.push('[placeholder=' + JSON.stringify(cut(placeholder, 100)) + ']');
        return out;
    };
    const valueOf = (el, role, name) => {
        if ((tagOf(el) === 'PROGRESS' || tagOf(el) === 'METER') && (tagOf(el) === 'METER' || el.hasAttribute('value'))) return el.value + '/' + el.max;
        if (tagOf(el) === 'SELECT' && !el.multiple) { const option = el.selectedOptions[0]; return option ? clean(option.label) : ''; }
        const field = tagOf(el) === 'INPUT' || tagOf(el) === 'TEXTAREA';
        if (field && ['textbox', 'searchbox', 'spinbutton', 'slider', 'combobox'].includes(role)) return el.type !== 'password' ? el.value : '';
        if (['spinbutton', 'slider', 'progressbar', 'scrollbar', 'meter'].includes(role)) return clean(el.getAttribute('aria-valuetext') || el.getAttribute('aria-valuenow') || '');
        if (role === 'combobox') { const shown = textOf(el); return shown !== name ? shown : ''; }
        return '';
    };
    const listOptions = (select, depth) => {
        let listed = 0, more = 0;
        const option = (o, group, d) => {
            if (o.hidden) return;
            if (listed >= maxOptions) { more++; return; }
            listed++;
            const parts = ['option'], label = clean(o.label);
            const flag = (on, name) => { if (on) parts.push('[' + name + ']'); };
            if (label) parts.push(JSON.stringify(cut(label, 100)));
            flag(o.selected, 'selected'); flag(o.disabled || matches(group, ':disabled'), 'disabled');
            push(d, parts.join(' '));
        };
        for (const child of select.children) {
            if (tagOf(child) === 'OPTION') option(child, select, depth);
            if (tagOf(child) !== 'OPTGROUP') continue;
            if (listed < maxOptions) push(depth, 'group ' + JSON.stringify(cut(clean(child.label), 100)));
            for (const o of child.children) if (tagOf(o) === 'OPTION') option(o, child, depth + 1);
        }
        if (more) push(depth, 'text: … ' + more + ' more options (find_in_snapshot searches them; fill_input picks one by its label or value)');
    };
    const childrenOf = node => flatChildren(node, shadowOf);
    const SKIP = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE', 'HEAD', 'META', 'LINK', 'TITLE']);
    const walk = (node, depth, invisible) => {
        for (const child of shownChildren(node, childrenOf(node))) {
            if (truncated) return;
            if (child.nodeType === 3) { if (!invisible && !outsideModal(child)) addText(child.data, depth); }
            else if (child.nodeType === 1 && !SKIP.has(tagOf(child))) visit(child, depth);
        }
    };
    const walkDocument = (doc, depth) => {
        const top = native(doc, 'body') || native(doc, 'documentElement'), style = top && styleOf(top);
        if (style && rendered(top, style.display === 'contents') && !inHiddenContents(top)) walk(top, depth, style.visibility !== 'visible');
        flush();
    };
    const visit = (el, depth) => {
        const view = viewOf(el), style = view.getComputedStyle(el);
        const contents = style.display === 'contents', invisible = style.visibility !== 'visible';
        if (el.getAttribute('aria-hidden') === 'true' || !rendered(el, contents)) return;
        if (el.inert === true || outsideModal(el)) return;
        let role = invisible ? null : roleOf(el);
        const parent = el.parentElement;
        if (!role && !invisible && style.cursor === 'pointer' && parent && view.getComputedStyle(parent).cursor !== 'pointer') role = 'clickable';
        if (!role) {
            const block = !contents && !style.display.startsWith('inline');
            if (block) flush();
            walk(el, depth, invisible);
            if (block) flush();
            return;
        }
        flush();
        const holder = role === 'clickable' && !!el.querySelector(INTERACTIVE);
        const name = nameOf(el, holder ? 'group' : role) || (MEDIA.has(tagOf(el)) ? mediaName(el) : '');
        const value = noValues ? '' : valueOf(el, role, name), at = lines.length;
        const parts = [role];
        if (name) parts.push(JSON.stringify(cut(name, 100)));
        parts.push(...details(el, role, name), '[ref=' + refOf(el) + ']');
        push(depth, parts.join(' ') + (value ? ': ' + JSON.stringify(cut(value, 100)) : ''));
        if (role === 'iframe') {
            if (depth >= maxDepth || hidesContents(el)) return;
            let doc = null; try { doc = el.contentDocument; } catch (e) {}
            if (!doc) {
                push(depth + 1, 'text: (another origin: not readable)');
                if (!truncated) foreign.push(refOf(el));
            }
            else walkDocument(doc, depth + 1);
            return;
        }
        if (role === 'combobox' && tagOf(el) === 'SELECT') {
            if (depth < maxDepth) listOptions(el, depth + 1);
            return;
        }
        if ((LEAF.has(role) && !holder) || depth >= maxDepth) return;
        walk(el, depth + 1);
        flush();
        if (NAMED_BY_TEXT.has(role) && !name) foldText(at, depth, role);
        if (role === 'treeitem' && name) dropText(at, depth, name);
    };
    const whole = native(root, 'nodeType') === 9, start = whole ? native(root, 'body') || native(root, 'documentElement') : root;
    if (start && !inertFrom(start)) { if (whole) walkDocument(root, 0); else if (!inHiddenContents(start)) visit(start, 0); }
    flush();
    return { lines, truncated, foreign, moved };
};"#
);

/// `snapshot`'s outline of the page, or of the element `selector` names
/// (CSS, `>>>`, or a ref), at most `depth` levels deep and within
/// `limits`, its new refs numbered above `floor`: `{status: 'missing'}` or
/// `{status: 'ok', url, title, text, truncated, foreign, refs}`
/// (`foreign`: see the outline; `refs`: the highest ref number given).
pub fn snapshot(selector: Option<&str>, depth: Option<u32>, limits: Limits, floor: u64) -> String {
    let helpers = element_helpers(floor);
    let target = selector.map_or_else(|| "null".to_string(), string_literal);
    let depth = depth.unwrap_or(MAX_DEPTH);
    let Limits { chars, options } = limits;
    format!(
        "(() => {{ {NATIVE} {RESOLVE} {helpers} {OUTLINE} const target = {target}; \
         const root = target === null ? document : resolve(target); \
         if (!root) return {{ status: 'missing' }}; \
         const result = outline(root, {depth}, {chars}, {options}); \
         return {{ status: 'ok', url: location.href, title: native(document, 'title'), text: result.lines.join('\\n'), truncated: result.truncated, foreign: result.foreign, moved: result.moved, refs: refCount() }}; }})()"
    )
}

/// The page's outline as `click_element` and `hover` compare it before and
/// after the action (`report_changes`, #312): `{same, lines, truncated,
/// refs}`. The lines are the snapshot's, without the fields' values: they
/// are never read, so a reply that lists changed lines echoes none (a
/// page may show what was typed elsewhere). `same`: whether an earlier
/// read marked this document, which the document a navigation loaded is
/// not; this read marks it. New refs are numbered above `floor`, as by
/// [`snapshot`].
pub fn changes_read(floor: u64) -> String {
    let helpers = element_helpers(floor);
    format!(
        "(() => {{ {NATIVE} {helpers} {OUTLINE} const key = Symbol.for('browser-control-mcp.outline-read'); \
         const same = document[key] === true; document[key] = true; \
         const result = outline(document, {MAX_DEPTH}, {CHANGES_MAX_CHARS}, {SNAPSHOT_MAX_OPTIONS}, true); \
         return {{ same, lines: result.lines, truncated: result.truncated, moved: result.moved, refs: refCount() }}; }})()"
    )
}

/// `find_in_snapshot`'s search of the whole page's outline: the lines that
/// contain `text` (case-insensitive) or match `regex`, each under its
/// ancestors, at most [`FIND_MAX_MATCHES`] of them (a `- …` line marks
/// skipped lines): `{status: 'ok', url, matches, text, foreign, refs}`
/// (the unreadable frames, see the outline; new refs numbered above
/// `floor`, as by [`snapshot`]). An invalid regex throws.
pub fn find(text: Option<&str>, regex: Option<&str>, floor: u64) -> String {
    let helpers = element_helpers(floor);
    format!(
        "(() => {{ {NATIVE} {helpers} {OUTLINE} const {{ lines, foreign, moved }} = outline(document, {MAX_DEPTH}, {FIND_MAX_CHARS}, {FIND_MAX_OPTIONS}); \
         return Object.assign({}, {{ foreign, moved, refs: refCount() }}); }})()",
        filter_call("lines", text, regex)
    )
}

/// [`find`]'s search over `lines`, an outline the server put together (the
/// page's with its frames of another origin spliced in).
pub fn find_in_lines(lines: &[&str], text: Option<&str>, regex: Option<&str>) -> String {
    let lines = serde_json::to_string(lines).unwrap_or_else(|_| "[]".to_string());
    format!(
        "(() => {{ const lines = {lines}; return {}; }})()",
        filter_call("lines", text, regex)
    )
}

/// The search of `find` over the outline lines `lines` (a JavaScript
/// expression): `{status: 'ok', url, matches, text}`.
fn filter_call(lines: &str, text: Option<&str>, regex: Option<&str>) -> String {
    let literal = |value: Option<&str>| value.map_or_else(|| "null".to_string(), string_literal);
    format!(
        "((lines, text, pattern) => {{ \
         const re = pattern === null ? null : new RegExp(pattern); \
         const test = re ? content => re.test(content) : content => content.toLowerCase().includes(text.toLowerCase()); \
         const depthOf = line => line.search(/\\S/) / 2; \
         const shown = new Set(); let matches = 0; \
         lines.forEach((line, i) => {{ \
           if (!test(line.slice(line.indexOf('- ') + 2))) return; \
           matches++; if (matches > {FIND_MAX_MATCHES}) return; \
           shown.add(i); let depth = depthOf(line); \
           for (let j = i - 1; j >= 0 && depth > 0; j--) {{ const d = depthOf(lines[j]); if (d < depth) {{ shown.add(j); depth = d; }} }} \
         }}); \
         const out = []; let previous = -1; \
         for (const i of [...shown].sort((a, b) => a - b)) {{ \
           if (previous >= 0 && i !== previous + 1) out.push('  '.repeat(depthOf(lines[i])) + '- …'); \
           out.push(lines[i]); previous = i; \
         }} \
         return {{ status: 'ok', url: location.href, matches, text: out.join('\\n') }}; }})({lines}, {}, {})",
        literal(text),
        literal(regex),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A snapshot's limits with room for `chars` characters alone.
    fn few(chars: usize) -> Limits {
        Limits {
            chars,
            ..SNAPSHOT_LIMITS
        }
    }

    /// The first JSON string literal after `marker` in `expression`.
    fn literal_after(expression: &str, marker: &str) -> String {
        let start = expression.find(marker).unwrap() + marker.len();
        let mut values = serde_json::Deserializer::from_str(&expression[start..]).into_iter();
        values.next().unwrap().unwrap()
    }

    /// ISSUE-4: the outline follows the rendered tree (shadow roots, slots,
    /// same-origin iframes), leaves hidden elements out, keeps refs in the
    /// map the resolver reads, and never prints a password.
    #[test]
    fn outline_follows_the_rendered_tree() {
        let expression = snapshot(None, None, SNAPSHOT_LIMITS, 0);
        for needle in [
            "node.shadowRoot",
            "assignedNodes({ flatten: true })",
            "el.contentDocument",
            "checkVisibility",
            "aria-hidden",
            "new WeakRef(el)",
            "el.type !== 'password'",
            "Symbol.for('browser-control-mcp.refs')",
        ] {
            assert!(expression.contains(needle), "{needle}");
        }
        // The resolver reads the very map the outline fills
        let key = "Symbol.for('browser-control-mcp.refs')";
        assert!(RESOLVE.contains(key) && ELEMENT_HELPERS.contains(key));
        assert!(expression.contains(&format!(", {SNAPSHOT_MAX_CHARS}, {SNAPSHOT_MAX_OPTIONS});")));
        assert!(expression.contains("const target = null;"));
    }

    /// ISSUE-20: tables without headers are layout (their table, rows and
    /// cells leave only their content), and a cell is named by its content
    /// only when that content is plain text (folded into the name), so its
    /// children never repeat it.
    #[test]
    fn tables_do_not_repeat_their_text() {
        for needle in [
            "const layoutTable",
            "table.tHead",
            "table.caption",
            "tagOf(cell) === 'TH'",
        ] {
            assert!(OUTLINE.contains(needle), "{needle}");
        }
        let from_content = ELEMENT_HELPERS
            .split("const FROM_CONTENT = new Set([")
            .nth(1)
            .and_then(|rest| rest.split("]);").next())
            .unwrap();
        assert!(!from_content.contains("'cell'") && !from_content.contains("'columnheader'"));
        assert!(
            OUTLINE.contains("const foldText"),
            "cells of plain text fold it into their name"
        );
    }

    /// ISSUE-25: a clickable that holds interactive elements is not a
    /// leaf named from its whole text: its contents are listed.
    #[test]
    fn clickable_containers_list_their_contents() {
        assert!(OUTLINE.contains("const INTERACTIVE = "), "{OUTLINE}");
        assert!(
            OUTLINE.contains("const holder = role === 'clickable' && "),
            "{OUTLINE}"
        );
        assert!(OUTLINE.contains("(LEAF.has(role) && !holder)"), "{OUTLINE}");
    }

    /// ISSUE-29: ARIA widgets show their value: a combobox input its text,
    /// a spinbutton or slider its aria-valuetext (else aria-valuenow), and
    /// a combobox that is not a field the text it shows, unless that is
    /// already its name.
    #[test]
    fn aria_widgets_show_their_value() {
        assert!(
            OUTLINE.contains(
                "['textbox', 'searchbox', 'spinbutton', 'slider', 'combobox'].includes(role)"
            ),
            "{OUTLINE}"
        );
        assert!(
            OUTLINE
                .contains("el.getAttribute('aria-valuetext') || el.getAttribute('aria-valuenow')"),
            "{OUTLINE}"
        );
        assert!(OUTLINE.contains("valueOf(el, role, name)"), "{OUTLINE}");
    }

    /// ISSUE-104: an element's labels come from one map of the labels of
    /// its root, built once per call: `el.labels` scanned the whole
    /// document for each element (30 000 buttons took 7 s on Chrome).
    #[test]
    fn labels_are_read_from_one_map_per_call() {
        let parts = [
            "const labelsOf = el =>",
            "new WeakMap()",
            "native(root, 'querySelectorAll')('label')",
            "label.control",
            "const labels = labelsOf(el);",
        ];
        for part in parts {
            assert!(ELEMENT_HELPERS.contains(part), "{part}");
        }
        assert!(!ELEMENT_HELPERS.contains("el.labels"), "{ELEMENT_HELPERS}");
    }

    /// ISSUE-91: a field's placeholder (often the format it expects) shows
    /// when it is not already its name (a field without a label is named
    /// by it): `textbox "Email" [placeholder="you@example.com"]`.
    #[test]
    fn placeholders_show_unless_they_are_the_name() {
        assert!(OUTLINE.contains("details(el, role, name)"), "{OUTLINE}");
        assert!(
            OUTLINE.contains("placeholder !== name") && OUTLINE.contains("'[placeholder='"),
            "{OUTLINE}"
        );
    }

    /// ISSUE-48: an element made draggable, or a drop zone (a drop or
    /// dragover handler attribute), has a role and a ref for `drag`; a
    /// draggable one says so (links and images, draggable by default, not).
    #[test]
    fn drag_sources_and_targets_have_refs() {
        assert!(
            OUTLINE.contains("const draggable = el => el.getAttribute('draggable') === 'true';"),
            "{OUTLINE}"
        );
        assert!(OUTLINE.contains("|| draggable(el) || handles(el, 'drop') || handles(el, 'dragover') ? 'clickable' : null;"), "{OUTLINE}");
        assert!(
            OUTLINE.contains("flag(draggable(el), 'draggable');"),
            "{OUTLINE}"
        );
    }

    /// #312: the outline read for `report_changes` reads no field's
    /// value, marks the document it read, and says whether it was marked.
    #[test]
    fn the_changes_read_has_no_values() {
        let read = changes_read(7);
        assert!(read.contains("const refFloor = 7;"), "{read}");
        assert!(
            read.contains(
                "const value = noValues ? '' : valueOf(el, role, name), at = lines.length;"
            ),
            "{read}"
        );
        assert!(
            read.contains(&format!(
                "outline(document, {MAX_DEPTH}, {CHANGES_MAX_CHARS}, {SNAPSHOT_MAX_OPTIONS}, true);"
            )),
            "{read}"
        );
        assert!(
            read.contains("const same = document[key] === true; document[key] = true;"),
            "{read}"
        );
        // The snapshot still reads them
        assert!(snapshot(None, None, few(100), 0).contains("outline(root, 1000, 100, 25);"));
    }

    /// #314: a field is `[required]` from the native `required`, or from
    /// `aria-required="true"` on a role WAI-ARIA 1.2 gives it to (its own
    /// or inherited, as a searchbox's from textbox): once, never twice.
    #[test]
    fn aria_required_fields_are_required() {
        assert!(
            OUTLINE.contains("flag(el.required === true || given(el, 'required') || el.getAttribute('aria-required') === 'true' && REQUIRABLE.has(role), 'required');"),
            "{OUTLINE}"
        );
        assert!(
            OUTLINE
                .contains("'searchbox', 'spinbutton', 'switch', 'textbox', 'tree', 'treegrid']);"),
            "{OUTLINE}"
        );
        assert!(!OUTLINE.contains("'button', 'columnheader'"), "{OUTLINE}");
    }

    /// #310: a handler set from script as a property (`el.onclick = f`)
    /// counts as one set as an attribute: the element is clickable, with a
    /// ref (but the body's, which pages set to close their menus). A
    /// listener added with `addEventListener` is out of the page's sight.
    #[test]
    fn handlers_set_from_script_count() {
        assert!(
            OUTLINE.contains("const handles = (el, event) => el.hasAttribute('on' + event) || el !== native(el.ownerDocument, 'body') && given(el, event);"),
            "{OUTLINE}"
        );
        assert!(
            OUTLINE.contains("return handles(el, 'click') || el.hasAttribute('tabindex')"),
            "{OUTLINE}"
        );
    }

    /// ISSUE-55: an element whose text is slotted into its shadow tree
    /// (`aria-labelledby` naming a `<span><slot></span>`, as web components
    /// do) is named by it: `innerText` does not see slotted nodes.
    #[test]
    fn slotted_text_names_elements() {
        assert!(
            ELEMENT_HELPERS.contains("flatChildren(node, host => host.shadowRoot).map(flatText)"),
            "{ELEMENT_HELPERS}"
        );
        assert!(
            crate::util::js::COMPOSED
                .contains("tagOf(node) === 'SLOT' ? node.assignedNodes({ flatten: true }) : []"),
            "the flat tree's children are the shared ones"
        );
        assert!(
            ELEMENT_HELPERS.contains(
                "|| (el.querySelector && el.querySelector('slot') ? clean(flatText(el)) : '');"
            ),
            "{ELEMENT_HELPERS}"
        );
    }

    /// ISSUE-49: a field the page or the browser rejects is `[invalid]`
    /// (`aria-invalid`, or `:user-invalid` once the user changed it), with
    /// why: its error message, description or the browser's validation
    /// message.
    #[test]
    fn invalid_fields_say_why() {
        assert!(OUTLINE.contains("const invalid = el => {"), "{OUTLINE}");
        assert!(
            OUTLINE.contains(
                "aria === null || aria === 'false' ? matches(el, ':user-invalid') : true"
            ),
            "{OUTLINE}"
        );
        assert!(OUTLINE.contains("why = idText(el, 'aria-errormessage') || idText(el, 'aria-describedby') || clean(el.validationMessage || given(el, MESSAGE) || '');"), "{OUTLINE}");
        assert!(OUTLINE.contains("out.push('[invalid]'); if (why) out.push('[error=' + JSON.stringify(cut(why, 100)) + ']');"), "{OUTLINE}");
    }

    /// #364: a control a disabled `<fieldset>` disables is `[disabled]`, as
    /// one with its own attribute (the `disabled` property says only that).
    #[test]
    fn a_control_of_a_disabled_fieldset_is_disabled() {
        assert!(
            OUTLINE.contains("flag(matches(el, ':disabled') || given(el, 'disabled') || "),
            "{OUTLINE}"
        );
    }

    /// ISSUE-46: a native `<select>` lists its options under its combobox
    /// (labels, selected and disabled, optgroups as groups, no refs: they
    /// are picked with fill_input), at most a few in `snapshot` with a line
    /// saying how many more; the search sees them all.
    #[test]
    fn native_select_lists_its_options() {
        assert!(
            OUTLINE.contains("if (role === 'combobox' && tagOf(el) === 'SELECT') {"),
            "{OUTLINE}"
        );
        assert!(
            OUTLINE.contains(
                "flag(o.selected, 'selected'); flag(o.disabled || matches(group, ':disabled'), 'disabled');"
            ),
            "{OUTLINE}"
        );
        assert!(
            OUTLINE.contains(
                "'text: … ' + more + ' more options (find_in_snapshot searches them; fill_input picks one by its label or value)'"
            ),
            "{OUTLINE}"
        );
        let snap = snapshot(None, None, SNAPSHOT_LIMITS, 0);
        assert!(
            snap.contains(&format!(
                "outline(root, 1000, {SNAPSHOT_MAX_CHARS}, {SNAPSHOT_MAX_OPTIONS})"
            )),
            "{snap}"
        );
        let search = find(Some("x"), None, 0);
        assert!(
            search.contains(&format!(
                "outline(document, 1000, {FIND_MAX_CHARS}, {FIND_MAX_OPTIONS})"
            )),
            "{search}"
        );
        // The whole page read for a search across frames sees them all too
        let whole = snapshot(None, None, FIND_LIMITS, 0);
        assert!(whole.contains(&format!(", {FIND_MAX_OPTIONS})")), "{whole}");
    }

    /// ISSUE-40: progress bars and meters show their value, a details'
    /// summary whether it is expanded, a modal dialog is marked, and what
    /// the page made inert (an inert subtree, everything outside an open
    /// modal dialog, text included) is left out.
    #[test]
    fn widgets_states_and_inert_content() {
        assert!(
            OUTLINE.contains("PROGRESS: 'progressbar', METER: 'meter'"),
            "{OUTLINE}"
        );
        assert!(
            OUTLINE.contains("if ((tagOf(el) === 'PROGRESS' || tagOf(el) === 'METER') && "),
            "{OUTLINE}"
        );
        assert!(
            OUTLINE.contains("el.parentElement.open ? 'true' : 'false'"),
            "{OUTLINE}"
        );
        assert!(
            OUTLINE.contains("flag(role === 'dialog' && el.matches(':modal'), 'modal');"),
            "{OUTLINE}"
        );
        assert!(
            OUTLINE.contains("if (el.inert === true || outsideModal(el)) return;"),
            "{OUTLINE}"
        );
        assert!(OUTLINE.contains("if (child.nodeType === 3) { if (!invisible && !outsideModal(child)) addText(child.data, depth); }"), "{OUTLINE}");
    }

    /// #166: `<video>` and `<audio>` are leaves with a ref and their
    /// playback state (playing, paused or ended, muted, seeking, controls,
    /// buffering, stalled), the time only while paused or ended (a playing
    /// one changes on every snapshot), a duration only when finite; a
    /// decorative video (autoplay, muted, loop, no controls, no label) is
    /// left out; one without a label is named by its file, never by a
    /// `data:` or `blob:` URL nor a query.
    #[test]
    fn media_elements_show_their_playback_state() {
        for needle in [
            "VIDEO: 'video', AUDIO: 'audio'",
            "'progressbar', 'meter', 'video', 'audio']",
            "if (tag === 'VIDEO' && decorative(el)) return null;",
            "el.autoplay && el.muted && el.loop && !el.controls",
            "!el.hasAttribute('aria-label') && !el.hasAttribute('aria-labelledby') && !el.hasAttribute('title')",
            "el.ended ? '[ended]' : el.paused ? '[paused]' : '[playing]'",
            "flag(el.muted, 'muted'); flag(el.seeking, 'seeking'); flag(el.controls, 'controls');",
            "matches(el, ':stalled')",
            "el.readyState < 3 || matches(el, ':buffering')",
            "if (el.paused || el.ended) out.push('[time=' + seconds(el.currentTime) + (isFinite(el.duration) ? '/' + seconds(el.duration) : '') + ']');",
            "(Math.round(t * 10) / 10).toFixed(1)",
            "if (MEDIA.has(tagOf(el))) out.push(...mediaStates(el));",
            "if (!src || /^(data|blob):/i.test(src)) return '';",
            "src.split(/[?#]/)[0]",
            "nameOf(el, holder ? 'group' : role) || (MEDIA.has(tagOf(el)) ? mediaName(el) : '')",
        ] {
            assert!(OUTLINE.contains(needle), "{needle}");
        }
        // Every media state is read in no try block of its own
        let states = OUTLINE.split("const mediaStates").nth(1).unwrap();
        let states = states.split("const roleOf").next().unwrap();
        assert!(!states.contains("try"), "{states}");
    }

    /// ISSUE-79: a tree item is named by its own text (not its nested
    /// items'), the cells of a grid are `gridcell`, and the outline shows
    /// descriptions, pressed and current states and live regions.
    #[test]
    fn names_descriptions_and_states_of_widgets() {
        assert!(
            ELEMENT_HELPERS.contains(
                "if (role === 'treeitem') { const own = ownText(el); if (own) return own; }"
            ),
            "{ELEMENT_HELPERS}"
        );
        assert!(
            ELEMENT_HELPERS.contains("['group', 'tree', 'treeitem'].includes(nested)"),
            "{ELEMENT_HELPERS}"
        );
        assert!(
            OUTLINE.contains("if (tag === 'TD' && gridOf(el)) return 'gridcell';"),
            "{OUTLINE}"
        );
        assert!(
            OUTLINE.contains(
                "out.push('[description=' + JSON.stringify(cut(description, 100)) + ']');"
            ),
            "{OUTLINE}"
        );
        for state in ["pressed", "current", "live"] {
            assert!(
                OUTLINE.contains(&format!("out.push('[{state}=' + ")),
                "{state}: {OUTLINE}"
            );
        }
        assert!(
            OUTLINE
                .contains("const LIVE = { alert: 'assertive', status: 'polite', log: 'polite' };"),
            "{OUTLINE}"
        );
        assert!(
            OUTLINE.contains("if (live(el)) return 'generic';"),
            "{OUTLINE}"
        );
        // The tree item's own text is its name, not a line of its own too
        let dropped = "if (role === 'treeitem' && name) dropText(at, depth, name);";
        assert!(OUTLINE.contains(dropped), "{OUTLINE}");
    }

    /// ISSUE-42: the outline walks the closed shadow roots it is handed
    /// (Chrome finds them; the page's script cannot).
    #[test]
    fn closed_shadow_roots_are_walked_when_handed() {
        assert!(
            OUTLINE.contains(
                "typeof __bcm_closed_roots__ !== 'undefined' && __bcm_closed_roots__.get(node)"
            ),
            "{OUTLINE}"
        );
    }

    /// #443: what only the page's scripts know of its elements is asked of
    /// them by the places of the elements, and the outline finds the same ones
    /// there: both go through the page alike. Told nothing, it reads them
    /// itself, as Firefox lets it.
    #[test]
    fn the_pages_scripts_are_asked_by_the_places_of_the_elements() {
        let asked = given();
        let shared = given_by_the_page!();
        assert!(asked.contains(shared) && OUTLINE.contains(shared));
        assert!(asked.contains("const told = [inside.length];"));
        assert!(asked.contains("if (gave) told.push([i, gave]);"));
        for needle in [
            "const [count, ...gave] = __bcm_given__[n] || [];",
            "if (count !== inside.length) { moved = true; return; }",
            "told ? (told.get(el) || {})[what] : gives(el.wrappedJSObject || el, what)",
        ] {
            assert!(OUTLINE.contains(needle), "{needle}");
        }
        // One whose attribute says it is not told: the outline sees it
        assert!(shared.contains("=== 'function' && !el.hasAttribute('on' + what)"));
    }

    /// #443: an outline is told what the page's scripts said of its elements
    /// when they said something, and says whether the page changed meanwhile.
    #[test]
    fn the_outline_is_told_what_the_pages_scripts_give() {
        // When the second of three elements has a handler, it is told so
        let some = serde_json::json!([[3, [1, {"click": true}]], [1]]);
        let outline = with_given("OUTLINE", &some);
        let declared = r#"const __bcm_given__ = [[3,[1,{"click":true}]],[1]];"#;
        assert!(outline.contains(declared), "{outline}");
        assert!(outline.contains("return (\nOUTLINE\n);"), "{outline}");
        // And with none, or no answer, it runs as it is
        let none = serde_json::json!([[3], [1]]);
        for given in [none, Value::Null, serde_json::json!("said")] {
            assert_eq!(with_given("OUTLINE", &given), "OUTLINE");
        }
        // Every outline says whether the page changed meanwhile
        for outline in [snapshot(None, None, SNAPSHOT_LIMITS, 0), changes_read(0)] {
            assert!(outline.contains("moved: result.moved"), "{outline}");
        }
        assert!(find(Some("a"), None, 0).contains("{ foreign, moved, refs: refCount() }"));
    }

    /// #443: what a custom element's class gives it is told as a control's own
    /// (its states, the message of a field the page rejects), and its labels are
    /// those whose control it is. #461: what throws as it is asked gives nothing,
    /// an `onclick` too, and a class with a `localName` or a `shadowRoot` of its
    /// own hides nothing of the others: the page is asked for the browser's.
    #[test]
    fn a_custom_element_shows_what_its_class_gives() {
        let asked = given();
        crate::util::js::assert_names_no_global(&asked);
        for needle in [
            "const shadow = native(el, 'shadowRoot', plain) || closedOf(el); if (shadow) go(shadow);",
            "if (!['iframe', 'frame'].includes(native(el, 'localName', plain))) continue;",
            "for (const what of native(inside[i], 'localName', plain).includes('-') ? ALL : HANDLERS)",
        ] {
            assert!(asked.contains(needle), "{needle}");
        }
        for needle in [
            &format!(
                "const gives = function {ASKER}(el, what) {{\n    try {{\n        if (HANDLERS.includes(what)) return"
            ),
            "if (!native(el, 'localName', plain).includes('-')) return false;",
            "flag(box ? el.checked : given(el, 'checked') || el.getAttribute('aria-checked') === 'true', 'checked');",
            "flag((role === 'option' && (el.selected || given(el, 'selected'))) || el.getAttribute('aria-selected') === 'true', 'selected');",
            "return el[what] === true && (what !== 'checked' || ['checkbox', 'radio'].includes(el.type));",
        ] {
            assert!(OUTLINE.contains(needle), "{needle}");
        }
        assert!(
            ELEMENT_HELPERS
                .contains("if (!('labels' in el) && !el.localName.includes('-')) return [];")
        );
    }

    /// ISSUE-27: the outline keeps the iframes it cannot read (their ref
    /// and element) for the server, and takes a size budget; the search
    /// runs the same filter over lines the server put together.
    #[test]
    fn unreadable_frames_are_kept_for_the_server() {
        assert!(
            OUTLINE.contains("if (!truncated) foreign.push(refOf(el));"),
            "{OUTLINE}"
        );
        assert!(
            OUTLINE.contains("return { lines, truncated, foreign, moved };"),
            "{OUTLINE}"
        );
        let budget = snapshot(None, None, few(1234), 0);
        assert!(budget.contains("outline(root, 1000, 1234, "), "{budget}");
        assert!(budget.contains("foreign: result.foreign"), "{budget}");
        let lines = find_in_lines(&["- button \"a\" [ref=f2e1]"], Some("a"), None);
        assert!(
            lines.contains(r#"const lines = ["- button \"a\" [ref=f2e1]"]"#),
            "{lines}"
        );
        let page = find(Some("a"), None, 0);
        assert!(
            page.contains("const { lines, foreign, moved } = outline(document"),
            "{page}"
        );
    }

    /// #334: an iframe at the last level shown is a line of its own, with no
    /// "not readable" line under it and no frame for the server to read.
    #[test]
    fn frames_below_the_last_level_are_not_read() {
        let frame = OUTLINE
            .split("if (role === 'iframe') {")
            .nth(1)
            .and_then(|rest| rest.split("return;\n        }").next())
            .unwrap();
        let stop = frame
            .find("if (depth >= maxDepth || hidesContents(el)) return;")
            .unwrap();
        assert!(stop < frame.find("foreign.push").unwrap(), "{frame}");
        assert!(stop < frame.find("(another origin: not readable)").unwrap());
    }

    /// #339: a native heading's level is the browser's where it has
    /// `:heading()` (which `headingoffset` and `headingreset` change), its
    /// tag's elsewhere; `aria-level` comes first; snapshot and audit_page
    /// read it alike.
    #[test]
    fn heading_levels_are_the_browsers() {
        for needle in [
            "CSS.supports('selector(:heading(1))')",
            "if (!headingSelector) return tag;",
            "for (let n = 1; n <= 9; n++) if (el.matches(':heading(' + n + ')')) return n;",
            "el.getAttribute('aria-level') || (/^H[1-6]$/.test(tagOf(el)) ? headingLevel(el) : '2')",
        ] {
            assert!(
                element_helpers(0).contains(needle) || OUTLINE.contains(needle),
                "{needle}"
            );
        }
        assert!(!OUTLINE.contains("el.tagName[1] : '2'"), "{OUTLINE}");
    }

    /// #338: a `<header>` or `<footer>` in an `<article>`, `<aside>`,
    /// `<main>`, `<nav>` or `<section>` (an ancestor in the flat tree, in
    /// its own document) is the section's, not the page's banner or
    /// contentinfo; an explicit role comes first.
    #[test]
    fn headers_of_a_section_are_not_the_pages() {
        let role_of = OUTLINE.split("const roleOf").nth(1).unwrap();
        let scoped = role_of.find("if (SCOPED[tag] && sectioned(el)) return SCOPED[tag];");
        let scoped = scoped.unwrap();
        assert!(scoped < role_of.find("if (TAGS[tag]) return TAGS[tag];").unwrap());
        assert!(role_of.find("if (explicit) return explicit;").unwrap() < scoped);
        for needle in [
            "SECTIONING = new Set(['ARTICLE', 'ASIDE', 'MAIN', 'NAV', 'SECTION'])",
            "for (let n = flatParent(el); n; n = flatParent(n))",
            "SCOPED = { HEADER: 'sectionheader', FOOTER: 'sectionfooter' }",
        ] {
            assert!(OUTLINE.contains(needle), "{needle}");
        }
    }

    /// #335: an element hidden by its `visibility` alone is walked without
    /// its text, so a child that is `visibility: visible` gets its line;
    /// what has no box (`display: none`, `content-visibility: hidden`) is
    /// still left out whole.
    #[test]
    fn visible_children_of_an_invisible_parent_are_shown() {
        for needle in [
            "invisible = style.visibility !== 'visible'",
            "!rendered(el, contents)) return;",
            "let role = invisible ? null : roleOf(el);",
            "walk(el, depth, invisible);",
            "if (!invisible && !outsideModal(child)) addText(child.data, depth);",
        ] {
            assert!(OUTLINE.contains(needle), "{needle}");
        }
        assert!(!OUTLINE.contains("visibilityProperty"), "{OUTLINE}");
    }

    /// #408: what an element shown hides of its contents (a closed
    /// `<details>`, `content-visibility: hidden`) is no line, its own text
    /// and `display: contents` children included, and names nothing; a
    /// hidden `<body>`'s text neither. #415: only a frame whose document
    /// the page cannot read is of another origin: one without a body (an
    /// SVG image) is walked from its root.
    #[test]
    fn hidden_contents_are_left_out() {
        for needle in [
            "for (const child of shownChildren(node, childrenOf(node)))",
            "if (depth >= maxDepth || hidesContents(el)) return;",
            "if (!doc) {",
            "else walkDocument(doc, depth + 1);",
            "if (whole) walkDocument(root, 0); else if (!inHiddenContents(start)) visit(start, 0);",
            "const top = native(doc, 'body') || native(doc, 'documentElement')",
            "walk(top, depth, style.visibility !== 'visible');",
        ] {
            assert!(OUTLINE.contains(needle), "{needle}");
        }
        for needle in [
            "(hiddenToo ? children : shownChildren(node, children))",
            "hiddenToo || hidesContents(node) ? '' : pseudoText(node, which)",
            "const referencedText = el => inHiddenContents(el) ? '' : ",
        ] {
            assert!(ELEMENT_HELPERS.contains(needle), "{needle}");
        }
    }

    /// #410: a form's field takes the place of the form's property of its
    /// name: a selector counts siblings without `children` and reads the
    /// `id` attribute, and a field named `required`, `disabled` or `inert`
    /// says nothing of its form.
    #[test]
    fn a_forms_fields_do_not_stand_for_its_properties() {
        for needle in [
            "const id = node.getAttribute('id');",
            "node.previousElementSibling",
            "node.nextElementSibling",
            "node.localName + (at > 1 || others ? ':nth-of-type(' + at + ')' : '')",
        ] {
            assert!(ELEMENT_LOCATORS.contains(needle), "{needle}");
        }
        assert!(!ELEMENT_LOCATORS.contains(".children"));
        for needle in [
            "el[what] === true",
            "el.required === true ||",
            "el.inert === true ||",
            "n.inert === true)",
        ] {
            assert!(OUTLINE.contains(needle), "{needle}");
        }
    }

    /// #414: a page served as XHTML names its tags in lower case: they are
    /// compared through `tagOf` alone.
    #[test]
    fn tags_are_compared_in_one_case() {
        for script in [OUTLINE, ELEMENT_HELPERS] {
            let bare = script
                .replace(".tagName.toLowerCase()", "")
                .replace(".tagName[1]", "");
            assert!(!bare.contains(".tagName"), "{bare}");
        }
    }

    /// #329: an element named by its content, and a field by its labels,
    /// are walked as the accessible-name computation walks them (CSS
    /// generated text, `attr()` in it, open shadow roots, the text as
    /// `text-transform` shows it, which `innerText` gave), not read from
    /// `innerText`; a label leaves out the field it names.
    #[test]
    fn names_from_content_are_the_browsers() {
        for needle in [
            "if (FROM_CONTENT.has(role)) { const named = contentText(el);",
            "labels.map(label => inHiddenContents(label) ? '' : contentText(label, el))",
            "const contentText = (el, named) => clean(textAlternative(el, el, false, named));",
            "node === named",
            "attr\\(",
            "style.textTransform === 'uppercase' ? text.toUpperCase()",
            "transformed(node.data, style)",
        ] {
            assert!(ELEMENT_HELPERS.contains(needle), "{needle}");
        }
        assert!(!ELEMENT_HELPERS.contains("labels.map(textOf)"));
    }

    /// ISSUE-4: the scope and the search reach JavaScript as one literal.
    #[test]
    fn scope_and_search_are_literals() {
        let crafted = r#"a"); window.__pwned = 1; ("#;
        let scoped = snapshot(Some(crafted), Some(2), SNAPSHOT_LIMITS, 0);
        assert_eq!(literal_after(&scoped, "const target = "), crafted);
        assert!(scoped.contains("outline(root, 2, "), "{scoped}");
        let found = find(Some(crafted), None, 0);
        assert_eq!(literal_after(&found, "})(lines, "), crafted);
        assert!(
            found.contains(&format!("{}, null)", string_literal(crafted))),
            "{found}"
        );
        assert!(find(None, Some("^button"), 0).contains("})(lines, null, \"^button\")"));
    }
}
