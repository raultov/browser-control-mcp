//! JavaScript snippets the tools evaluate in the page, shared by every
//! backend. Values from the agent reach JavaScript only as JSON string
//! literals, never by hand-escaping (a `\` used to break out of the string).

/// The world of a page the server's own snippets run in: they share the
/// document with the page's scripts, its events and its storage, and none of
/// their names (#443: on a page with a `class Map`, a bus named `Event` or a
/// `scrollY` of its own, `snapshot` failed, `fill_input` did, and `scroll` said
/// that nothing moved). On Chrome an isolated world
/// (`handler::cdp_domains::own_world`), on Firefox a sandbox
/// (`backend::bidi::page::own_world`). What a snippet keeps for the next one,
/// on the window or on an element (the refs of `snapshot`), is of that world,
/// so every snippet runs there: only the agent's code and what reads its value
/// run in the page's own.
pub(crate) const WORLD: &str = "browser-control-mcp";

/// `value` as a JavaScript string literal (JSON strings are valid JS).
pub fn string_literal(value: &str) -> String {
    serde_json::Value::String(value.to_owned()).to_string()
}

/// Declares `JSON`, `Object`, `Array` and `String` as the browser's own, for a
/// function that reads a value among the page's scripts, which may have theirs
/// (#459). No name is sure there, so each is what made a value, or the global
/// object's where the page says that a function of its own did (`List.prototype
/// = Array.prototype; List.prototype.constructor = List`). `JSON` is the global
/// object's, as no value leads to it.
macro_rules! builtins {
    () => {
        "const { JSON, Object, Array, String } = (realm => { \
         const own = (value, name, method) => (value.constructor || {})[method] ? value.constructor : realm[name]; \
         return { JSON: realm.JSON, Object: own({}, 'Object', 'getPrototypeOf'), \
             Array: own([], 'Array', 'isArray'), String: own('', 'String', 'fromCharCode') }; \
         })((function () { return this; })());"
    };
}
pub(crate) use builtins;

/// Reads `script` past the string, or the regular expression, `quote` opened.
#[cfg(test)]
fn skip_literal(script: &mut std::str::Chars, quote: char) {
    let mut class = false;
    while let Some(c) = script.next().filter(|&c| class || c != quote) {
        match c {
            '\\' => drop(script.next()),
            '[' | ']' if quote == '/' => class = c == '[',
            _ => {}
        }
    }
}

/// The names `script` reads or declares, and those of its properties: its
/// words, but those of its strings and regular expressions.
#[cfg(test)]
fn names(script: &str) -> Vec<String> {
    let (mut names, mut word, mut last) = (Vec::new(), String::new(), '(');
    let mut rest = script.chars();
    while let Some(c) = rest.next() {
        if c.is_ascii_alphanumeric() || "_$".contains(c) {
            word.push(c);
            last = c;
            continue;
        }
        names.extend((!word.is_empty()).then(|| std::mem::take(&mut word)));
        // A `/` after a value divides, elsewhere it opens an expression
        if "'\"`".contains(c) || (c == '/' && "(,=:?&|!;{".contains(last)) {
            skip_literal(&mut rest, c);
        }
        last = if c.is_whitespace() { last } else { c };
    }
    names.extend((!word.is_empty()).then_some(word));
    names
}

/// Fails when `script`, which runs among the page's scripts, names a global
/// they may have their own of ([`builtins`]). `document` they cannot.
#[cfg(test)]
pub(crate) fn assert_names_no_global(script: &str) {
    const DECLARED: [&str; 4] = ["JSON", "Object", "Array", "String"];
    const GLOBALS: &str = "ArrayBuffer BigInt Boolean CSS Date Element Error Event Function \
        HTMLCollection HTMLElement Int8Array Intl Map Math Node NodeList Number Promise Proxy \
        Reflect RegExp Set ShadowRoot Symbol TypeError Uint8Array WeakMap WeakSet \
        getComputedStyle globalThis isNaN parseFloat parseInt self window";
    let declares = script.contains(builtins!());
    for name in names(&script.replace(builtins!(), "")) {
        let theirs = GLOBALS.split_whitespace().any(|global| global == name)
            || (!declares && DECLARED.contains(&name.as_str()));
        assert!(!theirs, "{name}: {script}");
    }
}

/// Declares `bcmSlice(text, from, to)`: `text.slice(from, to)`, moved in
/// by one where an end would split a surrogate pair (an emoji). Text the
/// server cuts in the page is cut with it: half a pair is a lone surrogate,
/// which the browser connection cannot carry (#266, #268).
macro_rules! slice_text {
    () => {
        "const bcmSlice = (s, from, to) => { \
         const half = (i, bits) => (s.charCodeAt(i) & 0xFC00) === bits; \
         from = from > 0 ? from : 0; to = to < s.length ? to : s.length; \
         if (from > 0 && half(from, 0xDC00) && half(from - 1, 0xD800)) from++; \
         if (to < s.length && half(to - 1, 0xD800) && half(to, 0xDC00)) to--; \
         return s.slice(from, to); };"
    };
}
pub(crate) use slice_text;

/// [`slice_text`] as a constant, for snippets built with `format!`.
pub(crate) const SLICE_TEXT: &str = slice_text!();

/// Declares `native(node, name, like)`: the property `name` of `node` as the
/// browser defines it, a method ready to be called, and `viewOf(node)`: the
/// window of the node's document. An `<img>`, a `<form>`, an `<iframe>`, an
/// `<embed>` or an `<object>` takes, by its `name`, the place of a property
/// of its document: with `<img name=body>`, `document.body` is the image
/// (#426), as a field takes the place of its form's (#410). The property is
/// still on the prototypes, where this reads it. A snippet reads a document,
/// and what may be one (a root, a scope), in no other way: the test
/// `documents_are_read_through_native` finds a snippet that does, and
/// `tests/differential/document_names_matrix.py` tries every name. Each
/// snippet declares it once. It names no global, as the few snippets that run
/// among the page's scripts (see [`WORLD`]) declare it too: `super` reads the
/// property from the prototype given, as `Reflect.get` does. Those are of the
/// node `like`, if given: what a custom element's class puts in the place of a
/// property of every element is on its own.
macro_rules! native {
    () => {
        "const native = (node, name, like) => { \
         const value = ({ __proto__: ({}).constructor.getPrototypeOf(like || node), read() { return super[name]; } }).read.call(node); \
         return typeof value === 'function' ? value.bind(node) : value; }; \
         const viewOf = node => native(native(node, 'ownerDocument'), 'defaultView');"
    };
}
pub(crate) use native;

/// [`native`] as a constant, for snippets built with `format!`.
pub(crate) const NATIVE: &str = native!();

/// A snippet of `$value`, an expression that reads the document through
/// [`native`].
macro_rules! of_document {
    ($value:literal) => {
        concat!(
            "(() => { ",
            crate::util::js::native!(),
            " return ",
            $value,
            "; })()"
        )
    };
}
pub(crate) use of_document;

/// The separator of a selector that descends into an open shadow root or a
/// same-origin iframe: `host >>> inner`, chainable.
pub const PIERCE: &str = ">>>";

/// Whether `selector` is a ref from `snapshot` (`e12`) rather than CSS (no
/// HTML element is named like that, and custom elements need a hyphen).
pub fn is_ref(selector: &str) -> bool {
    let selector = selector.trim();
    selector.len() > 1
        && selector.starts_with('e')
        && selector[1..].bytes().all(|b| b.is_ascii_digit())
}

/// Whether `selector` names something inside a frame of another origin:
/// `f2e5`, `f2 >>> css` or `f2` (see `handler::frames`).
pub fn is_frame_selector(selector: &str) -> bool {
    let Some(rest) = selector.trim().strip_prefix('f') else {
        return false;
    };
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let tail = rest[digits..].trim_start();
    digits > 0 && (tail.is_empty() || tail.starts_with(PIERCE) || is_ref(tail))
}

/// The hint an error about a missing element adds for a ref.
pub fn ref_hint(selector: &str) -> &'static str {
    if is_ref(selector) || is_frame_selector(selector) {
        " (a ref from 'snapshot' lasts until the page navigates or its element is removed: take a new snapshot)"
    } else {
        ""
    }
}

/// Declares `resolve(target)`: the first element `target` names, or `null`.
/// A ref from `snapshot` (`e12`) names its element while it is in the page
/// (the map `util::outline` fills, in the top window: refs die with its
/// document).
/// A frame selector (`f2e5`, `f2 >>> css`) names, without its prefix, an
/// element of the document marked as that frame ([`frame_mark`]: the
/// server routes the call there), and nothing anywhere else.
/// Otherwise each `>>>`-separated part is a CSS selector matched inside
/// what the previous part matched (its open shadow root, or its document
/// when it is a same-origin iframe); anything else there throws, naming it.
/// A part the browser refuses as CSS that is Playwright's syntax
/// (`button:has-text("x")`, `text=x`, `a >> b`) or an XPath throws the
/// browser's error with what it is and what to give instead: agents wrote
/// them from Playwright's habits, and the browser's "is not a valid
/// selector" alone did not say why. Only a refused part is looked at, so
/// valid CSS is never taken for one.
pub(crate) const RESOLVE: &str = "const bcmQuery = (scope, part) => { \
        try { return native(scope, 'querySelector')(part); } catch (e) { \
            const playwright = /:(?:has-text|text(?:-is|-matches)?|visible|nth-match|left-of|right-of|above|below|near)(?![\\w-])|^(?:text|role|css|xpath|id|data-testid|internal:[\\w-]+)=|>>/.exec(part); \
            const why = /^\\(*\\.?\\//.test(part) ? 'XPath is not CSS' : playwright && `'${playwright[0]}' is Playwright syntax, not CSS`; \
            if (!why) throw e; \
            throw new SyntaxError(`${e.message} (${why}: name the element by a ref from snapshot or find_in_snapshot, or by a CSS selector)`); \
        } \
    }; \
    const resolve = target => { \
        const framed = /^\\s*f(\\d+)(?:\\s*>>>\\s*([\\s\\S]*\\S)|(e\\d+))?\\s*$/.exec(target); \
        if (framed) { \
            if (String(window[Symbol.for('browser-control-mcp.frame')]) !== framed[1] || !(framed[2] || framed[3])) return null; \
            target = framed[2] || framed[3]; \
        } \
        if (/^\\s*e\\d+\\s*$/.test(target)) { \
            const refs = window[Symbol.for('browser-control-mcp.refs')]; \
            const weak = refs && refs.get(target.trim()), found = weak && weak.deref(); \
            return found && found.isConnected ? found : null; \
        } \
        const parts = target.split('>>>').map(part => part.trim()); \
        let scope = document, el = null; \
        for (const [i, part] of parts.entries()) { \
            if (i > 0) { \
                if (el.shadowRoot) scope = el.shadowRoot; \
                else if (el.contentDocument) scope = el.contentDocument; \
                else throw new Error(`'${parts[i - 1]}' is neither an open shadow host nor a same-origin iframe, so '>>>' cannot descend into it`); \
            } \
            el = bcmQuery(scope, part); \
            if (!el) return null; \
        } \
        return el; \
    };";

/// Scrolls an element into view, for every snippet that does:
/// `intoView(el, {block, inline})`, at once whatever the page's
/// `scroll-behavior`. Where the page snaps (`scroll-snap-type` on its root),
/// Firefox 162 moves twice for one `scrollIntoView`: at once to where it
/// snaps, and some 20 ms later to the place asked for, where it stays. A
/// snippet that measured between the two gave a place the page left: a click
/// or a drop went to another element, and a capture put back the scroll before
/// the second move (#439). So it goes there with the snapping off, and is then
/// asked for the same place with it on, which moves it once, to where Chrome
/// goes (turned on alone, it did not always snap on a page that scrolls
/// smoothly). Only the root of the tab's page does so, not a frame's nor a box
/// that snaps. An inline style goes over any rule (an `!important` one in a
/// layer too), and no policy of the page refuses one a script sets so.
/// `tests/differential/snap_matrix.py` holds the ways a page snaps.
const INTO_VIEW: &str = "const intoView = (el, how) => { \
        const go = () => el.scrollIntoView({ behavior: 'instant', ...how }); \
        let top = viewOf(el); while (top.frameElement) top = viewOf(top.frameElement); \
        const page = native(top.document, 'documentElement'), style = page.style, snap = 'scroll-snap-type'; \
        if (!('scrollMaxX' in top) || !style || top.getComputedStyle(page).scrollSnapType === 'none') return go(); \
        const had = page.getAttribute('style'), was = [style.getPropertyValue(snap), style.getPropertyPriority(snap)]; \
        const by = native(top.document, 'scrollingElement') || page; \
        style.setProperty(snap, 'none', 'important'); \
        try { go(); } finally { \
            const there = { left: by.scrollLeft, top: by.scrollTop, behavior: 'instant' }; \
            style.setProperty(snap, ...was); \
            if (had === null) page.removeAttribute('style'); \
            by.scrollTo(there); \
        } };";

/// The `<iframe>` element whose ref is `owner` (a ref of the document it
/// runs in), or `null`; with `scroll`, scrolled into view first (the
/// nearest edge, so a visible frame does not move). `then` follows the
/// element (`.contentWindow` for Firefox, which serializes a window as its
/// browsing context).
pub fn frame_owner(owner: &str, scroll: bool, then: &str) -> String {
    let scrolled = match scroll {
        true => format!("{INTO_VIEW} intoView(el, {{ block: 'nearest', inline: 'nearest' }});"),
        false => String::new(),
    };
    on_element(owner, "null", &format!("{scrolled} return el{then};"))
}

/// How a point goes through an `<iframe>`, for every snippet that takes
/// one out of a frame or into it. Each added the frame's rect and border
/// with code of its own, without its padding, a CSS transform or `zoom`:
/// a click went to another element of the frame (#406; #291 was the same
/// for a frame of another origin). `frameMap(frame)`: `{out, into}`, a
/// point of the frame's viewport as one of the viewport holding it, and
/// back. The transforms over the frame are the browser's own: the
/// `offsetX`/`offsetY` of events of a type of the server's, made in the
/// frame element's own window (Firefox gives `0, 0` for one made in
/// another), at three points far apart, as they are whole pixels. They
/// leave CSS `zoom` out on both browsers (Chrome 158, Firefox 162), which
/// `currentCSSZoom` gives. The middle of the frame's rect is the middle of
/// its box whatever turns it (a perspective apart, which is not followed).
/// `framesOver(win)`: the same-origin frames `win` is in, innermost
/// first, each `{frame, out, into}`; `outOf(frames, point)` and
/// `intoFrames(frames, point)` go through them all, and `boxOut(frames,
/// box)` gives what holds a box once out. Measure after any scroll.
/// `tests/differential/frame_point_matrix.py` holds the layouts.
const FRAME_POINTS: &str = "const frameMap = frame => { \
        const win = viewOf(frame), style = win.getComputedStyle(frame), r = frame.getBoundingClientRect(); \
        const type = 'browser-control-mcp-point', far = 100000, zoom = frame.currentCSSZoom || 1; let at = [0, 0]; \
        const note = e => { at = [e.offsetX / zoom, e.offsetY / zoom]; e.stopImmediatePropagation(); }; \
        const offset = (x, y) => { frame.dispatchEvent(new win.MouseEvent(type, { clientX: x, clientY: y })); return at; }; \
        frame.addEventListener(type, note); \
        const start = offset(0, 0), right = offset(far, 0), down = offset(0, far); \
        frame.removeEventListener(type, note); \
        const a = (right[0] - start[0]) / far, b = (down[0] - start[0]) / far, c = (right[1] - start[1]) / far, d = (down[1] - start[1]) / far; \
        const det = a * d - b * c, turned = Math.abs(b) + Math.abs(c) > 0.0001, px = name => parseFloat(style[name]) || 0; \
        const dx = px('borderLeftWidth') + px('paddingLeft') - (turned ? frame.offsetWidth : r.width * Math.abs(a)) / 2; \
        const dy = px('borderTopWidth') + px('paddingTop') - (turned ? frame.offsetHeight : r.height * Math.abs(d)) / 2; \
        const cx = r.left + r.width / 2, cy = r.top + r.height / 2; \
        return { out: ([x, y]) => [cx + (d * (x + dx) - b * (y + dy)) / det, cy + (a * (y + dy) - c * (x + dx)) / det], \
            into: ([x, y]) => [a * (x - cx) + b * (y - cy) - dx, c * (x - cx) + d * (y - cy) - dy] }; }; \
    const framesOver = win => { const frames = []; \
        for (let w = win; w.frameElement; w = viewOf(w.frameElement)) frames.push({ frame: w.frameElement, ...frameMap(w.frameElement) }); \
        return frames; }; \
    const outOf = (frames, point) => frames.reduce((at, f) => f.out(at), point); \
    const intoFrames = (frames, point) => frames.reduceRight((at, f) => f.into(at), point); \
    const boxOut = (frames, box) => { \
        const corners = [[box.left, box.top], [box.right, box.top], [box.left, box.bottom], [box.right, box.bottom]].map(corner => outOf(frames, corner)); \
        const xs = corners.map(corner => corner[0]), ys = corners.map(corner => corner[1]); \
        return { left: Math.min(...xs), top: Math.min(...ys), right: Math.max(...xs), bottom: Math.max(...ys) }; };";

/// Where the content of the `<iframe>` whose ref is `owner` shows, in CSS
/// pixels of the viewport of the topmost window its script reaches
/// (through its same-origin frames): `{status: 'ok', x, y, across, down}`,
/// or `missing`. `x`, `y`: the content's corner; `across` and `down`: what
/// a pixel to the right and one down in the frame is there (`[1, 0]` and
/// `[0, 1]` without a transform). Input to a frame of another origin is
/// sent to the page at the point they give.
pub fn frame_origin(owner: &str) -> String {
    status_of(owner, &[FRAME_POINTS, FRAME_ORIGIN].join(" "))
}

const FRAME_ORIGIN: &str = "const frames = [frameMap(el), ...framesOver(viewOf(el))]; \
         const [x, y] = outOf(frames, [0, 0]), step = 1000; \
         const along = point => { const at = outOf(frames, point); return [(at[0] - x) / step, (at[1] - y) / step]; }; \
         return { status: 'ok', x, y, across: along([step, 0]), down: along([0, step]) };";

/// The page's composed tree, for every snippet that walks it: the open
/// shadow roots, the slots and the hit test through them. Each tool that
/// reads the page walked it with code of its own, and each had its own
/// bug there (#267, #286, #290, #291, #311): they share these, and
/// `tests/differential/tree_matrix.py` puts an element in each place of
/// the tree for every tool. `rootsIn(scope, rootOf)`: the shadow roots
/// under a document or a root, nested ones included, each after the
/// roots before its host, where `rootOf(element)` gives an element's
/// root (the outline's also knows the closed ones Chrome hands it);
/// `openRoots(scope)`: the open ones. `flatChildren(node, rootOf)`: down
/// the flat tree, as the page is shown: a host's shadow tree, a slot's
/// assigned nodes (else its own content), else a node's children.
/// `flatParent(node)`: up it, into the slot a node is assigned to, else
/// to its parent, out of a shadow root to its host; `null` at the
/// document. `deepestAt(root, x, y)`: the element a hit test of `root`
/// finds at a point, through the open shadow roots of the hosts it names.
/// `tagOf(node)`: an HTML element's tag in upper case, also in a document
/// served as XHTML, whose `tagName` is in lower case (#414).
/// `rendered(el, contents)`: whether it has a box, or is `display:
/// contents` (`contents`), which has none of its own. An element can be
/// shown without its contents (#408: their text has a box, so a `Range`
/// does not tell): `hidesContents(el)`, `content-visibility: hidden`
/// (`hidden=\"until-found\"` too) where the browsers apply it, a box of
/// `BOXES` or a frame; `shownChildren(node, children)`, `children` less
/// what `node` hides, by that or as a closed `<details>`, all but its
/// summary; `inHiddenContents(node)`, whether an ancestor hides it so.
pub(crate) const COMPOSED: &str = "const tagOf = node => node.namespaceURI === 'http://www.w3.org/1999/xhtml' ? node.localName.toUpperCase() : node.tagName; \
    const styleOf = (el, pseudo) => (viewOf(el) || window).getComputedStyle(el, pseudo); \
    const rootsIn = (scope, rootOf) => { const roots = []; \
        const walk = node => { for (const e of native(node, 'querySelectorAll')('*')) { const root = rootOf(e); if (root) { roots.push(root); walk(root); } } }; \
        walk(scope); return roots; }; \
    const openRoots = scope => rootsIn(scope, e => e.shadowRoot); \
    const flatChildren = (node, rootOf) => { const shadow = rootOf(node); if (shadow) return Array.from(shadow.childNodes); \
        const assigned = tagOf(node) === 'SLOT' ? node.assignedNodes({ flatten: true }) : []; \
        return assigned.length ? assigned : Array.from(node.childNodes); }; \
    const flatParent = node => node.assignedSlot || node.parentElement || (node.parentNode && native(node.parentNode, 'host')) || null; \
    const deepestAt = (root, x, y) => { let el = native(root, 'elementFromPoint')(x, y); \
        while (el && el.shadowRoot) { const inner = el.shadowRoot.elementFromPoint(x, y); if (!inner || inner === el) break; el = inner; } \
        return el; }; \
    const rendered = (el, contents) => contents || (el.checkVisibility ? el.checkVisibility() : el.getClientRects().length > 0); \
    const BOXES = ['block', 'inline-block', 'flow-root', 'list-item', 'flex', 'inline-flex', 'grid', 'inline-grid']; \
    const hidesContents = el => { if (el.nodeType !== 1) return false; const style = styleOf(el); \
        return style.contentVisibility === 'hidden' && (BOXES.includes(style.display) || ['IFRAME', 'FRAME'].includes(tagOf(el))); }; \
    const shownChildren = (node, children) => { \
        if (hidesContents(node)) return []; \
        if (tagOf(node) !== 'DETAILS' || node.open) return children; \
        const content = styleOf(node, '::details-content').contentVisibility; \
        if (content && content !== 'hidden') return children; \
        const summary = node.querySelector(':scope > summary'); return children.filter(child => child === summary); }; \
    const inHiddenContents = node => { \
        if (node.nodeType === 1 && node.checkVisibility && node.checkVisibility()) return false; \
        for (let n = node, up = flatParent(n); up; n = up, up = flatParent(n)) if (!shownChildren(up, [n]).length) return true; \
        return false; };";

/// The frame of another origin under the viewport point `(x, y)`, reached
/// through the same-origin frames and open shadow roots over it: `[its
/// window, x, y]` with the point in that frame's viewport (whole CSS
/// pixels), or `null` when the point is in this document or one of its
/// same-origin frames (on the frame's border or padding too), which input
/// sent here reaches. Firefox sends a tab's input to the top document,
/// never into a frame of another process (#287). The point in the frame
/// goes through the CSS transforms over it (`FRAME_POINTS`, #291).
pub fn frame_at((x, y): (f64, f64)) -> String {
    format!(
        "(() => {{ {NATIVE} {COMPOSED} {FRAME_POINTS} let doc = document, x = {x}, y = {y}; \
         for (let depth = 0; depth < 32; depth++) {{ \
             const el = deepestAt(doc, x, y); \
             if (!el || (el.localName !== 'iframe' && el.localName !== 'frame') || !el.contentWindow) return null; \
             const style = viewOf(el).getComputedStyle(el); \
             const pad = side => parseFloat(style['padding' + side]); \
             const inner = frameMap(el).into([x, y]).map(at => Math.floor(at + 0.01)); \
             const width = el.clientWidth - pad('Left') - pad('Right'), height = el.clientHeight - pad('Top') - pad('Bottom'); \
             if (inner[0] < 0 || inner[1] < 0 || inner[0] >= width || inner[1] >= height) return null; \
             let content = null; try {{ content = el.contentDocument; }} catch (e) {{}} \
             if (!content) return [el.contentWindow, inner[0], inner[1]]; \
             doc = content; [x, y] = inner; \
         }} return null; }})()"
    )
}

/// Arms the window it runs in to note the next `pointermove` it gets
/// ([`pointer_seen`]): whether mouse input sent to the page reaches it.
pub(crate) const POINTER_ARM: &str = "(() => { const key = Symbol.for('browser-control-mcp.pointer'); window[key] = false; \
    addEventListener('pointermove', () => { window[key] = true; }, { capture: true, once: true }); return true; })()";

/// Whether the window armed by [`POINTER_ARM`] got a `pointermove` since. A
/// page whose scripts are off runs no listener ([`SCRIPTS_OFF`]): the mouse
/// was there once its root is hovered, a style the browser sets.
pub(crate) fn pointer_seen() -> String {
    format!(
        "(() => {{ {NATIVE} return window[Symbol.for('browser-control-mcp.pointer')] === true || {SCRIPTS_OFF} && native(document, 'documentElement').matches(':hover'); }})()"
    )
}

/// Whether the scripts of the page are off: by a CSP `sandbox`, an
/// `<iframe sandbox>`, the browser's setting for the site or
/// `Emulation.setScriptExecutionDisabled`. Chrome then runs no callback
/// (a timer, a frame, a listener), a snippet's included, though it runs
/// the snippet (measured on Chrome 158); Firefox 162 runs a snippet's.
pub(crate) const SCRIPTS_OFF: &str =
    "((window.matchMedia && matchMedia('(scripting: none)')) || {}).matches === true";

/// Declares how a snippet waits for the page: `until(ms, how)`, a promise of
/// what `how` gives the function it is passed (`until(500, done =>
/// addEventListener('resize', done))`), or of nothing after `ms`. The page
/// keeps that time with its own timers, and some have none that run: one
/// whose scripts are off ([`SCRIPTS_OFF`], #418), and one that put a clock of
/// its own in their place, as a test's fake one. So the server keeps it too:
/// it runs such a snippet with `page_wait::ticking`, which has the page
/// evaluate [`TICK`] every 100 ms, and the tick after `ms` ends the wait,
/// with `null`.
pub(crate) const UNTIL: &str = "const waits = window[Symbol.for('browser-control-mcp.waits')] ||= new Set(); \
    const until = (ms, how) => new Promise(resolve => { \
        const wait = { ticks: Math.ceil(ms / 100) + 1, done: value => { waits.delete(wait); resolve(value); } }; \
        waits.add(wait); \
        try { setTimeout(() => wait.done(), ms); how(wait.done); } catch (e) { wait.done(); } \
    });";

/// A tick of the server's clock, for what the snippets of the page wait for
/// ([`UNTIL`]).
pub(crate) const TICK: &str = "(() => { for (const wait of window[Symbol.for('browser-control-mcp.waits')] || []) if (--wait.ticks < 1) wait.done(null); return true; })()";

/// A snippet that waits for the page: `wait` (with `until`, [`UNTIL`]),
/// then gives `value`.
pub(crate) fn waiting(wait: &str, value: &str) -> String {
    format!("(async () => {{ {UNTIL} {wait}; return {value}; }})()")
}

/// A snippet that ends once the page ran what waits for its next frame, and the
/// timers that it leaves, or after 100 ms.
pub(crate) fn ran_on() -> String {
    let ran = "await until(100, done => requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(done))))";
    waiting(ran, "true")
}

/// Marks the window it runs in as frame `number` of its tab, so frame
/// selectors of that number resolve there (see `resolve`).
pub fn frame_mark(number: usize) -> String {
    format!("window[Symbol.for('browser-control-mcp.frame')] = {number}")
}

/// `(function() { const el = <selector>; if (!el) return <missing>; <body> })()`:
/// the one shape every element snippet has (the selector may pierce, see
/// [`RESOLVE`]).
fn on_element(selector: &str, missing: &str, body: &str) -> String {
    format!(
        "(function() {{ {NATIVE} {RESOLVE} const el = resolve({}); if (!el) return {missing}; {body} }})()",
        string_literal(selector)
    )
}

/// An element snippet answering `{ status: 'missing' }` when `selector`
/// names nothing (the shape of every status snippet).
fn status_of(selector: &str, body: &str) -> String {
    on_element(selector, "{ status: 'missing' }", body)
}

/// Scrolls the first element matching `selector` into view. Returns
/// `{status: 'missing'}`, `{status: 'hidden'}` (no layout box, nothing to
/// scroll to) or `{status: 'done', before, after, in_view}` with the window
/// positions, so the reply can tell what moved. `in_view` is whether part
/// of its box is left once cut by the viewport and by each ancestor that
/// clips it (#348). Sideways it moves only as far as the element needs, and a
/// carousel that snaps goes back from one on the near half of its next slide:
/// it is then asked for the middle, as a click does (#444).
pub fn scroll_into_view(selector: &str) -> String {
    let body = [COMPOSED, IN_VIEW, INTO_VIEW, SCROLL_INTO_VIEW].join(" ");
    status_of(selector, &body)
}

const SCROLL_INTO_VIEW: &str = "const before = { x: scrollX, y: scrollY }, win = viewOf(el); \
    const shown = how => { intoView(el, { block: 'center', ...how }); return inView(el, el.getBoundingClientRect(), win); }; \
    let in_view = shown(); \
    const r = el.getBoundingClientRect(); \
    if (r.width === 0 && r.height === 0) return { status: 'hidden' }; \
    in_view = in_view || shown({ inline: 'center' }); \
    return { status: 'done', before, after: { x: scrollX, y: scrollY }, in_view };";

/// `inView(el, r, win)`: whether part of `el`'s box `r` is left once cut
/// by `win`'s viewport and by each ancestor, in the flat tree, that clips
/// it: one whose `overflow` (or `contain: paint`) cuts its content and that
/// holds `el` in its containing-block chain (an absolutely positioned box
/// escapes a static ancestor, a fixed one every ancestor without a
/// transform, a filter or containment). #348: only the viewport cut it, so
/// an element an `overflow: clip` parent hid whole was said to be in view.
/// The root and the body are left to the viewport, where their overflow
/// goes; a `clip-path` is not read.
const IN_VIEW: &str = "const inView = (el, r, win) => { \
        const doc = el.ownerDocument, ends = [native(doc, 'body'), native(doc, 'documentElement')], cut = { left: Math.max(r.left, 0), top: Math.max(r.top, 0), \
            right: Math.min(r.right, win.innerWidth), bottom: Math.min(r.bottom, win.innerHeight) }; \
        const paints = s => /paint|strict|content/.test(s.contain); \
        const fixes = s => s.transform !== 'none' || s.perspective !== 'none' || s.filter !== 'none' || paints(s) || /layout/.test(s.contain) || /transform|perspective|filter/.test(s.willChange); \
        const holds = (s, position) => position === 'fixed' ? fixes(s) : position === 'absolute' ? s.position !== 'static' || fixes(s) : true; \
        let position = win.getComputedStyle(el).position; \
        for (let node = flatParent(el); node && !ends.includes(node); node = flatParent(node)) { \
            const s = win.getComputedStyle(node); \
            if (!holds(s, position)) continue; \
            position = s.position; \
            if (s.display === 'inline' || s.display === 'contents') continue; \
            const x = s.overflowX !== 'visible' || paints(s), y = s.overflowY !== 'visible' || paints(s); \
            const b = node.getBoundingClientRect(), left = b.left + node.clientLeft, top = b.top + node.clientTop; \
            if (x) { cut.left = Math.max(cut.left, left); cut.right = Math.min(cut.right, left + node.clientWidth); } \
            if (y) { cut.top = Math.max(cut.top, top); cut.bottom = Math.min(cut.bottom, top + node.clientHeight); } \
        } \
        const open = (low, high, size) => size === 0 ? high >= low : high > low; \
        return open(cut.left, cut.right, r.width) && open(cut.top, cut.bottom, r.height); };";

/// Scrolls the window by `(left, top)` (JavaScript expressions) and returns
/// `{status: 'done', before, after}` with the window positions.
pub fn scroll_by(left: &str, top: &str) -> String {
    format!(
        "(function() {{ const before = {{ x: scrollX, y: scrollY }}; \
         window.scrollBy({{ left: {left}, top: {top}, behavior: 'instant' }}); \
         return {{ status: 'done', before, after: {{ x: scrollX, y: scrollY }} }}; }})()"
    )
}

/// Scrolls the first element matching `selector` into view and returns the
/// viewport point a click should use, once checked that a click there
/// reaches the element: `{status: 'ok', x, y, disabled, width, height}`
/// (`disabled`: a disabled control, whose click handler never runs; `width`
/// and `height`: its box's part in the viewport), or `missing`, `hidden` (no
/// visible box), `outside` (not in the viewport even after scrolling),
/// `covered` (with `by`, the element on top, and `x`, `y`) or `unreachable`
/// (the point reaches an ancestor, `by`, instead: `off` names the
/// outermost element of its chain that takes no pointer events (the value
/// is inherited, so that is where it was set), `''` for the element itself,
/// or is `null` when something the ancestor draws over it does, such as a
/// `::after` loading layer; it read as "covered by 'main'", and closing
/// `main` is no advice). A `hidden` or `outside` control with a visible
/// `<label>` names it (`label: {css, text}`): clicking the label is how a
/// user reaches it. A pointer click lands on whatever is at the point, so
/// without the check an overlay, or the page corner for a hidden element,
/// would get it. The control's own label (or the element its
/// `aria-labelledby` names) does not count as covering it: styled
/// checkboxes and switches hide the input under their label's decoration,
/// and clicking a label clicks its control. The point is the top
/// window's, a whole pixel of it: for an element inside iframes it is taken
/// out of them (`FRAME_POINTS`) and checked as the input goes, from the
/// top window down through each frame to the element's document, so what is
/// checked is where the click lands (#406). In a frame shown smaller a
/// pixel of the page is several of the frame's: when the nearest whole
/// point misses the element, the ones around it are tried.
pub fn click_point(selector: &str) -> String {
    let body = [FRAME_POINTS, INTO_VIEW, CLICK_POINT].join(" ");
    status_of(selector, &body)
}

const CLICK_POINT: &str = "intoView(el, { block: 'center', inline: 'center' }); \
    const win = viewOf(el); \
    const shown = node => Array.from(node.getClientRects()).some(r => r.width > 0 && r.height > 0); \
    const labels = el.localName.includes('-') ? Array.from(native(el.getRootNode(), 'querySelectorAll')('label')).filter(label => label.control === el) \
        : Array.from(el.labels || []); \
    const label = () => { \
        const own = labels.find(shown); \
        if (!own) return undefined; \
        const css = el.id && own.htmlFor === el.id ? 'label[for=\"' + CSS.escape(el.id) + '\"]' : own.id ? '#' + CSS.escape(own.id) : null; \
        return { css, text: own.textContent.replace(/\\s+/g, ' ').trim().slice(0, 60) }; \
    }; \
    const shape = Array.from(el.getClientRects()).find(r => r.width > 0 && r.height > 0); \
    if (!shape || win.getComputedStyle(el).visibility !== 'visible') return { status: 'hidden', label: label() }; \
    const disabled = el.matches(':disabled') || !!el.closest('button:disabled'); \
    const left = Math.max(shape.left, 0), right = Math.min(shape.right, win.innerWidth); \
    const top = Math.max(shape.top, 0), bottom = Math.min(shape.bottom, win.innerHeight); \
    if (right <= left || bottom <= top) return { status: 'outside', label: label() }; \
    const mid = (low, high) => { const c = Math.round((low + high) / 2); \
        return c >= high && c - 1 >= low ? c - 1 : c < low && c + 1 < high ? c + 1 : c; }; \
    const middle = [mid(left, right), mid(top, bottom)]; \
    const name = node => { \
        const kind = typeof node.className === 'string' && node.className.trim() ? '.' + node.className.trim().split(/\\s+/)[0] : ''; \
        const id = node.getAttribute('id'); return node.localName + (id ? '#' + id : '') + kind; \
    }; \
    const covered = hit => { \
        if (!hit.contains(el)) return { status: 'covered', by: name(hit) }; \
        let off = null; \
        for (let node = el; node && node !== hit; node = node.parentElement) { \
            if (win.getComputedStyle(node).pointerEvents !== 'none') break; \
            off = node === el ? '' : name(node); \
        } \
        return { status: 'unreachable', by: name(hit), off }; \
    }; \
    const root = el.getRootNode(), byId = native(root, 'getElementById'); \
    const named = (el.getAttribute('aria-labelledby') || '').split(/\\s+/).filter(Boolean).map(id => byId ? byId(id) : null); \
    const labelOf = hit => labels.concat(named).some(label => label && (label === hit || label.contains(hit))); \
    const frames = framesOver(win), inside = (view, [x, y]) => x >= 0 && y >= 0 && x < view.innerWidth && y < view.innerHeight; \
    const refusal = point => { \
        let at = point; \
        for (const { frame, into } of frames.slice().reverse()) { \
            if (!inside(viewOf(frame), at)) return { status: 'outside' }; \
            const over = native(frame.getRootNode(), 'elementFromPoint')(at[0], at[1]); \
            if (over && over !== frame) return { status: 'covered', by: name(over) }; \
            at = into(at); \
            if (!inside(frame.contentWindow, at)) return { status: 'outside' }; \
        } \
        const hit = native(root, 'elementFromPoint')(at[0], at[1]); \
        return hit && hit !== el && !el.contains(hit) && !labelOf(hit) ? covered(hit) : null; \
    }; \
    const [px, py] = outOf(frames, middle), points = [[Math.round(px), Math.round(py)]]; \
    if (frames.length) for (const x of [Math.floor(px), Math.ceil(px)]) for (const y of [Math.floor(py), Math.ceil(py)]) points.push([x, y]); \
    const box = boxOut(frames, { left, top, right, bottom }); \
    let refused = null; \
    for (const [x, y] of points) { \
        const why = refusal([x, y]); \
        if (!why) return { status: 'ok', x, y, disabled, width: box.right - box.left, height: box.bottom - box.top }; \
        refused = refused || { ...why, x, y }; \
    } \
    return refused;";

/// `pageBox(win, start)`: the box of the page of the window `win`, all that
/// can be scrolled to, `{x, y, width, height}` in document coordinates. A
/// page whose text runs right to left, or whose lines stack from the right
/// (`writing-mode: vertical-rl`), opens at 0 and overflows at negative ones
/// (#424). The browser says where it starts: Chrome in `start`, and Firefox
/// by where its scroll ends (`scrollMaxX`), at 0 and not at what overflows.
/// Less than a pixel below 0 is what they round.
const PAGE_BOX: &str = "const pageBox = (win, start) => { \
    const [page, body, scroller] = ['documentElement', 'body', 'scrollingElement'].map(name => native(win.document, name)); \
    const all = side => Math.max(page[side], body ? body[side] : 0), by = scroller || page, from = low => low < -1 ? low : 0; \
    const [x, y] = start || [win.scrollMaxX - by.scrollWidth + by.clientWidth, win.scrollMaxY - by.scrollHeight + by.clientHeight]; \
    return { x: from(x), y: from(y), width: all('scrollWidth'), height: all('scrollHeight') }; };";

/// Scrolls the first element matching `selector` into view (so lazily
/// drawn content is drawn) and measures it for `capture_screenshot`:
/// `{status: 'ok', x, y, width, height, cut, pageX, pageY}` in CSS pixels of
/// the top document (for an element inside iframes, what its box covers
/// there, `FRAME_POINTS`), cut to
/// the page (`cut: true` when a pixel of it or more was outside), whose box
/// starts at `pageX` and `pageY` (`PAGE_BOX`), or `missing`, or
/// `hidden` (no visible box), or `outside` (no part of it in the page,
/// with its `x` and `y`, even once scrolled to). Document coordinates, so
/// an element taller than the viewport is captured whole. The scroll
/// positions of its windows and of at most 50 scrollable ancestors are
/// kept first, for [`RESTORE_SCROLL`] after the capture (ISSUE-89: the
/// page was left scrolled); nothing is scrolled for a hidden element, and
/// they are put back at once for one outside the page. `start` is where the
/// page starts, when the browser told it (`PAGE_BOX`).
pub fn element_box(selector: &str, start: Option<(f64, f64)>) -> String {
    let start = format!("const start = {};", serde_json::json!(start));
    let body = [FRAME_POINTS, INTO_VIEW, PAGE_BOX, &start, ELEMENT_BOX].join(" ");
    status_of(selector, &body)
}

/// The key, on the evaluating window, of the scroll positions
/// [`element_box`] keeps (`Symbol.for` it).
pub const SCROLL_KEY: &str = "browser-control-mcp.scrolled";

/// Puts back the scroll positions [`element_box`] kept, and forgets them.
pub const RESTORE_SCROLL: &str = "(() => { const key = Symbol.for('browser-control-mcp.scrolled'), saved = window[key] || []; \
    delete window[key]; \
    for (const [node, left, top] of saved) { try { node.scrollTo({ left, top, behavior: 'instant' }); } catch (e) {} } \
    return saved.length; })()";

const ELEMENT_BOX: &str = "const win = viewOf(el); \
    const r = el.getBoundingClientRect(); \
    if (r.width === 0 || r.height === 0 || win.getComputedStyle(el).visibility !== 'visible') return { status: 'hidden' }; \
    const place = () => { const b = boxOut(framesOver(win), el.getBoundingClientRect()); let w = win; \
        while (w.frameElement) w = viewOf(w.frameElement); \
        const page = pageBox(w, start); \
        const x = b.left + w.scrollX, y = b.top + w.scrollY, endX = b.right + w.scrollX, endY = b.bottom + w.scrollY; \
        const left = Math.max(x, page.x), upper = Math.max(y, page.y), right = Math.min(endX, page.x + page.width), lower = Math.min(endY, page.y + page.height); \
        const cut = Math.max(left - x, upper - y, endX - right, endY - lower) >= 1; \
        return { x, y, left, upper, width: right - left, height: lower - upper, cut, page }; }; \
    const saved = []; \
    for (let w = win; ; w = viewOf(w.frameElement)) { saved.push([w, w.scrollX, w.scrollY]); if (!w.frameElement) break; } \
    for (let node = el, w = win, kept = 0; kept < 50; ) { \
        node = node.parentElement || (node.parentNode && native(node.parentNode, 'host')) || null; \
        if (!node) { if (!w.frameElement) break; node = w.frameElement; w = viewOf(node); } \
        if (node.scrollHeight > node.clientHeight || node.scrollWidth > node.clientWidth) { saved.push([node, node.scrollLeft, node.scrollTop]); kept++; } \
    } \
    const key = Symbol.for('browser-control-mcp.scrolled'); \
    window[key] = saved; \
    intoView(el, { block: 'center', inline: 'center' }); \
    const at = place(); \
    if (at.width <= 0 || at.height <= 0) { \
        for (const [node, left, top] of saved) { try { node.scrollTo({ left, top, behavior: 'instant' }); } catch (e) {} } \
        delete window[key]; \
        return { status: 'outside', x: at.x, y: at.y }; \
    } \
    return { status: 'ok', x: at.left, y: at.upper, width: at.width, height: at.height, cut: at.cut, pageX: at.page.x, pageY: at.page.y };";

/// Whether the elements `a` and `b` name are in two documents, such as a
/// same-origin iframe's (reached with `>>>`) and the page's: `true` or
/// `false`, and `false` when either names nothing (the tool then says so).
pub fn in_two_documents(a: &str, b: &str) -> String {
    format!(
        "(function() {{ {NATIVE} {RESOLVE} const a = resolve({}), b = resolve({}); return !!(a && b && a.ownerDocument !== b.ownerDocument); }})()",
        string_literal(a),
        string_literal(b)
    )
}

/// The viewport centre of the first element matching `selector`, where
/// `drag` drops: `{status: 'ok', x, y}` in the top window (out of the
/// frames it is in, `FRAME_POINTS`), or `missing`, `hidden` or `outside`. Nothing is
/// scrolled, so the element being dragged stays where it was checked.
pub fn drop_point(selector: &str) -> String {
    status_of(selector, &[FRAME_POINTS, DROP_POINT].join(" "))
}

const DROP_POINT: &str = "let win = viewOf(el); const frames = framesOver(win); \
    const box = Array.from(el.getClientRects()).find(r => r.width > 0 && r.height > 0); \
    if (!box || win.getComputedStyle(el).visibility !== 'visible') return { status: 'hidden' }; \
    const [x, y] = outOf(frames, [(box.left + box.right) / 2, (box.top + box.bottom) / 2]); \
    while (win.frameElement) win = viewOf(win.frameElement); \
    if (x < 0 || y < 0 || x >= win.innerWidth || y >= win.innerHeight) return { status: 'outside' }; \
    return { status: 'ok', x: Math.round(x), y: Math.round(y) };";

/// Resolves once the page's finite animations that are running have
/// finished (at most 1 s; endless ones, such as spinners, do not count),
/// with how many there were. A drag pressed while a sortable list still
/// animates its last reordering (CSS transitions, which change no DOM)
/// starts no drag. It waits for the page ([`UNTIL`]).
pub(crate) fn animations_done() -> String {
    waiting(
        concat!(
            native!(),
            " const running = native(document, 'getAnimations')().filter(a => a.playState === 'running' && a.effect && Number.isFinite(a.effect.getComputedTiming().endTime)); \
         if (running.length) await until(1000, done => Promise.allSettled(running.map(a => a.finished)).then(done))"
        ),
        "running.length",
    )
}

/// The start of [`drag_arm`] and [`html5_drag`]: disarms the drag that was `armed`, if one
/// is still. One whose press the page lost has nothing more to do that (#463): of two, the
/// first hid the next drag from the second, which dropped nothing. Its window may be gone.
const DISARM: &str = "const key = Symbol.for('browser-control-mcp.drag'), armed = window[key]; \
     delete window[key]; try { if (armed) armed.disarm(); } catch (e) {}";

/// Arms the document of `from` for a drag on Firefox: its next `dragstart`
/// is cancelled before the page sees it and its element remembered.
/// Firefox's WebDriver input starts a native HTML5 drag but never drops it,
/// leaving the page (and later drags) stuck mid-drag; [`html5_drag`]
/// replays it by script. Libraries such as SortableJS make an element
/// draggable only when it is pressed, so this cannot be decided before the
/// press. An iframe's window gets its own events, not the page's (#400).
pub(crate) fn drag_arm(from: &str) -> String {
    format!(
        "(() => {{ {NATIVE} {RESOLVE} {DISARM} const el = resolve({}), win = el ? viewOf(el) : window; \
         const state = {{ source: null }}; \
         const stop = e => {{ if (state.source) return; state.source = e.composedPath()[0] || e.target; e.preventDefault(); e.stopImmediatePropagation(); }}; \
         win.addEventListener('dragstart', stop, true); \
         state.disarm = () => win.removeEventListener('dragstart', stop, true); \
         window[key] = state; return true; }})()",
        string_literal(from)
    )
}

/// Disarms [`drag_arm`] and, when it caught a `dragstart`, replays the
/// HTML5 drag by script along `path` (top-window viewport points, the last
/// one the drop point): `dragstart` on the element, `dragenter`/`dragleave`
/// and `dragover` on the element under each point (a pause before each, as
/// sortable lists animate; on a hidden page, whose timers wait 1 s, a task
/// instead: a drag on a tab in the background took 10 s, #298; so on a page
/// whose timers never run, once the first pause showed it, [`UNTIL`]), then
/// `drop` where the last `dragover` was
/// cancelled (else `dragleave`) and `dragend`, sharing one `DataTransfer`.
/// All of it happens in the document of the element, a same-origin iframe's
/// too, whose viewport the points are taken to, and through its open shadow
/// roots (#400). Returns `{status: 'pointer'}` when no drag started (the
/// mouse goes on), `{status: 'refused'}` when the page cancelled its
/// `dragstart`, which starts none either (#401), else
/// `{status: 'simulated', dropped}`.
pub(crate) fn html5_drag(path: &[(f64, f64)], pause_ms: u128) -> String {
    let points: Vec<[f64; 2]> = path.iter().map(|&(x, y)| [x, y]).collect();
    let path = serde_json::to_string(&points).unwrap_or_else(|_| "[]".to_string());
    format!(
        "(async () => {{ {UNTIL} {NATIVE} {COMPOSED} {FRAME_POINTS} {DISARM} \
         const source = armed && armed.source, points = {path}; \
         if (!source || !points.length) return {{ status: 'pointer' }}; \
         const doc = source.ownerDocument, win = viewOf(source), frames = framesOver(win), path = points.map(point => intoFrames(frames, point)); \
         const data = new win.DataTransfer(), task = () => new Promise(resolve => {{ const channel = new MessageChannel(); channel.port1.onmessage = () => resolve(); channel.port2.postMessage(0); }}); \
         let timers = true; const wait = async () => {{ if (native(document, 'hidden') || !timers) await task(); else timers = await until({pause_ms}, () => {{}}) !== null; }}; \
         const fire = (node, type, [x, y]) => node.dispatchEvent(new win.DragEvent(type, {{ bubbles: true, cancelable: true, composed: true, dataTransfer: data, clientX: x, clientY: y }})); \
         if (!fire(source, 'dragstart', path[0])) return {{ status: 'refused' }}; \
         let over = null, dropped = false; \
         for (const point of path) {{ \
             await wait(); \
             const node = deepestAt(doc, point[0], point[1]) || native(doc, 'body'); \
             if (node !== over) {{ if (over) fire(over, 'dragleave', point); fire(node, 'dragenter', point); over = node; }} \
             dropped = !fire(node, 'dragover', point); \
         }} \
         const end = path[path.length - 1]; \
         fire(over, dropped ? 'drop' : 'dragleave', end); \
         fire(source, 'dragend', end); \
         return {{ status: 'simulated', dropped }}; }})()"
    )
}

/// Whether the document has finished loading: after a move in the history
/// the new document is committed but may still load, and one restored from
/// the back-forward cache fires no `load` (it is already complete). The
/// server asks again until it has (`page_wait::holds_before`): a listener
/// for `load` never ran on a page whose scripts are off ([`SCRIPTS_OFF`]).
/// Firefox's page for a load that failed (`about:neterror`) stays
/// `interactive`: it has nothing more to load.
pub(crate) const LOADED: &str = of_document!(
    "native(document, 'readyState') === 'complete' || /^about:\\w+error\\?/.test(native(document, 'documentURI'))"
);

/// `[URL, status]` of the document: the HTTP status of its own request,
/// from its navigation timing entry (`responseStatus`), or `null`. A history
/// move within the same document starts no navigation whose request names it
/// (#253).
pub(crate) const DOCUMENT_STATUS: &str = of_document!(
    "(() => { try { const entry = performance.getEntriesByType('navigation')[0]; \
     return [native(document, 'URL'), (entry && entry.responseStatus) || null]; } \
     catch (e) { return null; } })()"
);

/// What `fill_form` does with the element `selector` names:
/// `{status: 'missing'}`, `{status: 'box', checked, radio}` for a checkbox
/// or radio (it is clicked when its state differs, then read again), or
/// `{status: 'field'}` (it is filled like `fill_input`).
pub fn form_field(selector: &str) -> String {
    status_of(
        selector,
        "const W = viewOf(el); \
         const box = el instanceof W.HTMLInputElement && (el.type === 'checkbox' || el.type === 'radio'); \
         return box ? { status: 'box', checked: el.checked, radio: el.type === 'radio' } : { status: 'field' };",
    )
}

/// Most items `web_storage` lists.
pub const STORAGE_MAX_ITEMS: usize = 200;

/// Most characters of a value `web_storage` returns.
pub const STORAGE_MAX_VALUE: usize = 2000;

/// `web_storage`'s `action` (`get`, `set`, `delete`, `clear`) on the page's
/// `localStorage` or `sessionStorage` (`kind`), for `key` and `value`:
/// `{origin, items: [[key, value, length]], total}` for `get` (values cut
/// to [`STORAGE_MAX_VALUE`]), `{origin, had}` for `delete`,
/// `{origin, cleared}` for `clear`, `{origin}` for `set`. A page without
/// storage (an opaque origin) throws.
pub fn web_storage(action: &str, kind: &str, key: Option<&str>, value: Option<&str>) -> String {
    let literal = |v: Option<&str>| v.map_or_else(|| "null".to_string(), string_literal);
    format!(
        "(() => {{ const action = {}, key = {}, value = {}; \
         const store = {kind} === 'session' ? sessionStorage : localStorage, origin = location.origin; {SLICE_TEXT} \
         const item = k => {{ const v = store.getItem(k); return [k, bcmSlice(v, 0, {STORAGE_MAX_VALUE}), v.length]; }}; \
         if (action === 'get') {{ \
           if (key !== null) return {{ origin, total: store.getItem(key) === null ? 0 : 1, items: store.getItem(key) === null ? [] : [item(key)] }}; \
           const items = []; for (let i = 0; i < store.length && i < {STORAGE_MAX_ITEMS}; i++) items.push(item(store.key(i))); \
           return {{ origin, total: store.length, items }}; \
         }} \
         if (action === 'set') {{ store.setItem(key, value); return {{ origin }}; }} \
         if (action === 'delete') {{ const had = store.getItem(key) !== null; store.removeItem(key); return {{ origin, had }}; }} \
         const cleared = store.length; store.clear(); return {{ origin, cleared }}; }})()",
        string_literal(action),
        literal(key),
        literal(value),
        kind = string_literal(kind),
    )
}

/// What a focusing snippet ([`focus`], [`prepare_fill`]) answers for a custom
/// element whose class must focus it: a field made of others has a `focus()`
/// that hands the focus to the input inside it, and only the scripts of its page
/// see it (see [`WORLD`]). The element is then [`TO_FOCUS`], and the snippet goes
/// on, as [`once_focused`], once it was focused among them. Firefox lets a
/// snippet call that `focus()` itself.
pub(crate) const OWN_FOCUS: &str = "own_focus";

/// The element [`OWN_FOCUS`] speaks of.
pub(crate) const TO_FOCUS: &str = "window[Symbol.for('browser-control-mcp.focus')]";

/// The snippet `asked`, which answered [`OWN_FOCUS`], to go on with. Nothing in
/// the page says so: a dialog that a `focus()` opened stops the call there, and
/// what it left was taken for the next one's.
pub(crate) fn once_focused(asked: &str) -> String {
    format!("(focusedByPage => {asked})(true)")
}

/// Declares `asksFocus(el)`: whether to answer [`OWN_FOCUS`] for `el`, which is
/// asked for once. It focuses each iframe `el` is in first, in its parent:
/// Firefox sends keys to the top document's focused element, which a script
/// focus inside a frame may leave on the top `<body>` (TinyMCE), and a parent
/// may hand the focus to a frame whose policy refuses it. Never once the page
/// focused `el`: on Chrome that takes the focus from what is in the frame.
const ASKS_FOCUS: &str = "const asksFocus = el => { \
    if (typeof focusedByPage !== 'undefined') return false; \
    let w = viewOf(el); while (w.frameElement) { w.frameElement.focus(); w = viewOf(w.frameElement); } \
    if (!el.localName.includes('-') || el.wrappedJSObject) return false; \
    window[Symbol.for('browser-control-mcp.focus')] = el; return true; };";

/// Declares `focusInto(el)`, which focuses `el` and answers whether it
/// got the `focus` event (a field that blurs itself got it; a custom element
/// its class focused already, itself or what is in it, is left so, see
/// [`OWN_FOCUS`]), and `focusBlocked(doc, got)`: whether a focus that did not
/// land was refused by the Permissions-Policy of `doc`, which denies
/// `focus-without-user-activation` to a script focus without a user's
/// gesture (Chrome 158+, #165). Not when the element got the focus, nor
/// when its frame holds the focus (handed down by its parent): the element
/// refused it itself (#170). `document.featurePolicy` is Chrome's only,
/// and an older Chrome, which does not know the feature, answers
/// `allowsFeature` false: the name must be in `features()`.
const FOCUS_BLOCKED: &str = "const focusInto = el => { let got = false; const seen = () => { got = true; }; \
    const own = el.localName.includes('-'), active = native(el.getRootNode(), 'activeElement'); \
    el.addEventListener('focus', seen, true); \
    if (own && el.wrappedJSObject) { try { el.wrappedJSObject.focus(); } catch (e) {} } \
    else if (!own || !el.contains(active)) el.focus(); \
    el.removeEventListener('focus', seen, true); return got; }; \
    const focusBlocked = (doc, got) => { const p = native(doc, 'featurePolicy'); return !got && !native(doc, 'hasFocus')() && !!p && \
    p.features().includes('focus-without-user-activation') && p.allowsFeature('focus-without-user-activation') === false; };";

/// Focuses the element `selector` names (`press_key`): `{status}`
/// `missing`, `focused` (it, or an element inside it, has the focus),
/// `focus_blocked` (its frame's Permissions-Policy refuses a script focus,
/// a Chrome 158+ Permissions-Policy), `unfocusable` or `own_focus` (a custom
/// element that its page must focus first, see `OWN_FOCUS`).
pub fn focus(selector: &str) -> String {
    status_of(
        selector,
        &format!(
            "{ASKS_FOCUS} if (asksFocus(el)) return {{ status: '{OWN_FOCUS}' }}; {FOCUS_BLOCKED} \
             const got = focusInto(el); const active = native(el.getRootNode(), 'activeElement'); \
             return {{ status: active && (active === el || el.contains(active)) ? 'focused' : focusBlocked(el.ownerDocument, got) ? 'focus_blocked' : 'unfocusable' }};"
        ),
    )
}

/// Defines `fileInput(el)`: the `<input type=file>` a `<label>` is for (its
/// `control`, by `for` or by wrapping it), else `el` itself (#285). The
/// browser's own association: no other container, and no button that
/// opens a chooser from a script.
const FILE_INPUT: &str = "const fileInput = el => { const W = viewOf(el), c = el.control; \
     return el instanceof W.HTMLLabelElement && c instanceof W.HTMLInputElement && c.type === 'file' ? c : el; };";

/// Whether the element `selector` names, or the file input of the
/// `<label>` it names, can take files (`upload_file`): `{status}`
/// `missing`, `not_file` (not an `<input type=file>`), `disabled` or `ok`
/// (with `multiple`); with `via_label` and the input's tag, id or name
/// (`input`) when a label led to it.
pub fn file_input(selector: &str) -> String {
    status_of(selector, &[FILE_INPUT, FILE_INPUT_STATUS].concat())
}

/// [`file_input`]'s checks, on `input` ([`FILE_INPUT`]'s `fileInput`).
const FILE_INPUT_STATUS: &str = " const input = fileInput(el), W = viewOf(el); \
     const via = input !== el ? { via_label: true, input: 'input' + (input.id ? '#' + input.id : input.name ? '[name=' + input.name + ']' : '') } : {}; \
     if (!(input instanceof W.HTMLInputElement) || input.type !== 'file') return { status: 'not_file' }; \
     if (input.matches(':disabled')) return { status: 'disabled', ...via }; \
     return { status: 'ok', multiple: input.multiple, ...via };";

/// The element `selector` names itself (`null` when none), for commands
/// that take an element reference rather than a value.
pub fn element(selector: &str) -> String {
    on_element(selector, "null", "return el;")
}

/// Leaves the element `selector` names in Firefox where the scripts of the page
/// find it, and so do its developer tools, which evaluate among them: under the
/// property `key` of the document, which nothing lists. Whether there is one.
/// The snippet runs apart from them ([`WORLD`]), and needs nothing of theirs.
pub(crate) fn hand_over(selector: &str, key: &str) -> String {
    let key = string_literal(key);
    let body = format!(
        "Object.defineProperty(window.wrappedJSObject.document, {key}, {{ value: el, configurable: true }}); return true;"
    );
    on_element(selector, "false", &body)
}

/// The element `upload_file` sets the files of: the one `selector` names,
/// or the file input of the `<label>` it names (`null` when none).
pub fn file_input_element(selector: &str) -> String {
    on_element(
        selector,
        "null",
        &format!("{FILE_INPUT} return fileInput(el);"),
    )
}

/// The names of the files held by the `<input type=file>` `selector`
/// names, or by the file input of the `<label>` it names.
pub fn file_names(selector: &str) -> String {
    on_element(
        selector,
        "[]",
        &format!("{FILE_INPUT} return Array.from(fileInput(el).files || []).map(f => f.name);"),
    )
}

/// The property where the preparation keeps the value it found, for the
/// check to fire `change` (a symbol: it never collides with the page's).
const FILL_BEFORE: &str = "Symbol.for('browser-control-mcp.fill-before')";

/// The property of the document where the preparation keeps its `input`
/// watcher, which counts the characters typed into other fields than the
/// target: a code split over several boxes moves the focus to the next one
/// after each character (#177). Its name is written in [`PREPARE_FILL`].
const FILL_ELSEWHERE: &str = "Symbol.for('browser-control-mcp.fill-elsewhere')";

/// Whether `fill_input` replaces the content of a field or types after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FillMode {
    /// The text replaces the content.
    Replace,
    /// The text is typed at the end of the content.
    Append,
}

/// Readies the first element matching `selector` for `text` (`fill_input`).
/// A text field is focused and emptied (through the native `value` setter,
/// which frameworks such as React observe); a contenteditable element is
/// focused and its contents selected, so the first typed key replaces them
/// through `beforeinput` (rich text editors keep their own model, which
/// removing their DOM nodes would leave behind), and an empty `text`
/// deletes them through the editing commands; a `<select>` gets the option
/// whose value or label is `text`, a `<select multiple>` exactly the options
/// its lines name (none for an empty `text`): `chosen` (with `count` on a
/// multiple select); a date, time, range or colour input gets `text` as its
/// value (typing would go into its segments, or nothing): `valued`, or
/// `rejected` (with the `format` it expects). A chosen or valued element
/// gets its events from [`fill_dispatch`]: this snippet runs no handler of
/// the page then, so a dialog one opens (#307) blocks the page only once
/// the value is in. Returns `{status}`: `missing`,
/// `not_editable` (with `reason`, and `unfocused` when the focus did not
/// land), `focus_blocked` (the frame's Permissions-Policy refuses a script
/// focus, a Chrome 158+ Permissions-Policy), `no_option` (with `options`,
/// and on a multiple select the 1-based `line` of the text no option
/// matches, never the text: #346), `chosen`, `valued`, `own_focus` (as in
/// [`focus`]) or `ready`. Checking focus matters: typing goes to whatever element has
/// it, so an element that cannot take it would send the text elsewhere.
pub fn prepare_fill(selector: &str, text: &str, mode: FillMode) -> String {
    fill_snippet(
        selector,
        text,
        mode,
        &format!("{ASKS_FOCUS} {FOCUS_BLOCKED} {FRAME_POINTS} {INTO_VIEW} {PREPARE_FILL}"),
    )
}

/// `body` run on the element `selector` names, with `text`, `append` (the
/// [`FillMode`]) and `textOf` ([`TEXT_OF`]) defined.
fn fill_snippet(selector: &str, text: &str, mode: FillMode, body: &str) -> String {
    let append = mode == FillMode::Append;
    status_of(
        selector,
        &format!(
            "const text = {}; const append = {append}; {TEXT_OF} {CUSTOM_EDITOR} {body}",
            string_literal(text)
        ),
    )
}

/// The events of a `<select>` or value input [`prepare_fill`] chose or
/// valued (`input`, `change`; a value input is focused first): `selected`
/// (with `count` on a multiple select), or `set` with `matches`, and the
/// `value` it holds when a handler or the input changed it.
pub fn fill_dispatch(selector: &str, text: &str) -> String {
    fill_snippet(selector, text, FillMode::Replace, FILL_DISPATCH)
}

const FILL_DISPATCH: &str = "const W = viewOf(el); \
    const fire = () => { el.dispatchEvent(new Event('input', { bubbles: true })); el.dispatchEvent(new Event('change', { bubbles: true })); }; \
    if (el instanceof W.HTMLSelectElement) { fire(); return { status: 'selected', count: el.multiple ? el.selectedOptions.length : null }; } \
    const key = Symbol.for('browser-control-mcp.fill-kind'), kind = el[key]; delete el[key]; \
    el.focus(); fire(); \
    const matches = kind === 'color' ? el.value === text.toLowerCase() : kind === 'range' ? Number(el.value) === Number(text) : el.value === text; \
    return { status: 'set', matches, value: matches ? null : el.value };";

/// The text of a contenteditable element as typed into it: without the
/// zero-width placeholders rich text editors insert, with non-breaking
/// spaces as spaces.
const TEXT_OF: &str =
    "const textOf = n => n.textContent.replace(/\\uFEFF/g, '').replace(/\\u00A0/g, ' ');";

/// Whether the element is an editor of its own: neither a form field nor
/// contenteditable, but with an `EditContext` (Monaco on Chrome) or a
/// focusable text role; or a text field without a visible box, the hidden
/// input a code editor reads keys from (Monaco on Firefox, Ace,
/// CodeMirror 5). Its content is the page's model, out of reach of the
/// DOM: the keys a user would press select or reach it.
const CUSTOM_EDITOR: &str = "const custom = (e => { const V = viewOf(e); \
    const sized = Array.from(e.getClientRects()).some(r => r.width > 2 && r.height > 2); \
    if (e instanceof V.HTMLTextAreaElement || (e instanceof V.HTMLInputElement && ['text', 'search', ''].includes(e.getAttribute('type') || ''))) return !sized; \
    if (e instanceof V.HTMLInputElement || e.isContentEditable) return false; \
    return !!e.editContext || (['textbox', 'searchbox', 'combobox'].includes(e.getAttribute('role')) && e.tabIndex >= 0); })(el);";

const PREPARE_FILL: &str = "const W = viewOf(el); \
    if (el instanceof W.HTMLSelectElement) { \
        if (el.matches(':disabled')) return { status: 'not_editable', reason: 'disabled' }; \
        const options = Array.from(el.options); \
        const find = t => options.find(o => o.value === t) || options.find(o => o.label.trim() === t.trim()); \
        const lines = el.multiple ? text.split(/\\r?\\n/) : [text], wanted = el.multiple ? lines.filter(t => t.trim() !== '') : lines; \
        const picked = wanted.map(find), missing = wanted.findIndex((t, i) => !picked[i]); \
        if (missing >= 0) return { status: 'no_option', line: el.multiple ? lines.indexOf(wanted[missing]) + 1 : null, options: options.slice(0, 20).map(o => o.label.trim()) }; \
        if (el.multiple) options.forEach(o => { o.selected = picked.includes(o); }); else picked[0].selected = true; \
        return { status: 'chosen', count: el.multiple ? el.selectedOptions.length : null }; \
    } \
    const VALUED = { date: 'YYYY-MM-DD', time: 'HH:MM or HH:MM:SS', 'datetime-local': 'YYYY-MM-DDTHH:MM', month: 'YYYY-MM', week: 'YYYY-Www', range: 'a number', color: '#rrggbb' }; \
    const OWN = { month: /^\\d{4,}-(0[1-9]|1[0-2])$/, week: /^\\d{4,}-W(0[1-9]|[1-4]\\d|5[0-3])$/ }; \
    const declared = (el.getAttribute('type') || '').toLowerCase(); \
    const kind = !(el instanceof W.HTMLInputElement) ? null : VALUED[el.type] ? el.type : el.type === 'text' && OWN[declared] ? declared : null; \
    if (kind) { \
        if (el.matches(':disabled')) return { status: 'not_editable', reason: 'disabled' }; \
        if (el.readOnly) return { status: 'not_editable', reason: 'read-only' }; \
        const format = VALUED[kind]; \
        const valid = kind === 'range' ? text.trim() !== '' && !isNaN(Number(text)) : kind === 'color' ? /^#[0-9a-f]{6}$/i.test(text) : kind !== el.type ? text === '' || OWN[kind].test(text) : true; \
        if (!valid) return { status: 'rejected', format }; \
        const before = el.value, setValue = Object.getOwnPropertyDescriptor(W.HTMLInputElement.prototype, 'value').set; \
        setValue.call(el, text); \
        if (text !== '' && el.value === '') { setValue.call(el, before); return { status: 'rejected', format }; } \
        el[Symbol.for('browser-control-mcp.fill-kind')] = kind; \
        return { status: 'valued' }; \
    } \
    const field = el instanceof W.HTMLInputElement || el instanceof W.HTMLTextAreaElement; \
    const typed = ['text', 'search', 'email', 'url', 'tel', 'password', 'number']; \
    if (el instanceof W.HTMLInputElement && !typed.includes(el.type)) return { status: 'not_editable', reason: 'an input of type ' + el.type }; \
    if (!field && !el.isContentEditable && !custom) return { status: 'not_editable', reason: 'not an input, textarea or contenteditable element' }; \
    const host = custom && !Array.from(el.getClientRects()).some(r => r.width > 2 && r.height > 2) ? (() => { \
        let box = el.parentElement; \
        while (box && !(box.getBoundingClientRect().width >= 20 && box.getBoundingClientRect().height >= 10)) box = box.parentElement; \
        if (!box) return null; \
        intoView(box, { block: 'nearest' }); \
        const win = viewOf(el), r = box.getBoundingClientRect(); \
        const middle = [(Math.max(r.left, 0) + Math.min(r.right, win.innerWidth)) / 2, (Math.max(r.top, 0) + Math.min(r.bottom, win.innerHeight)) / 2]; \
        const [x, y] = outOf(framesOver(win), middle); \
        return { x: Math.round(x), y: Math.round(y) }; })() : null; \
    if (field && el.matches(':disabled')) return { status: 'not_editable', reason: 'disabled' }; \
    if (field && el.readOnly) return { status: 'not_editable', reason: 'read-only' }; \
    if (asksFocus(el)) return { status: 'own_focus' }; \
    const got = focusInto(el); \
    const active = native(el.getRootNode(), 'activeElement'); \
    if (active !== el && !(el.isContentEditable && active && active.contains(el))) return focusBlocked(el.ownerDocument, got) ? { status: 'focus_blocked' } \
        : { status: 'not_editable', reason: 'it cannot take focus (hidden or inert)', unfocused: true }; \
    const mac = /Mac|iPhone|iPad/.test(W.navigator.platform), mod = mac ? 'Meta' : 'Control'; \
    const clear = !append && text === '' ? [{ key: 'Backspace', modifiers: [] }] : []; \
    const keys = append ? [{ key: mac ? 'ArrowDown' : 'End', modifiers: [mod] }] : [{ key: 'a', modifiers: [mod] }].concat(clear); \
    if (custom) return { status: 'ready', prefix: '', click: host, keys }; \
    { const doc = el.ownerDocument, key = Symbol.for('browser-control-mcp.fill-elsewhere'), old = doc[key]; \
      if (old) native(doc, 'removeEventListener')('input', old.watch, true); \
      const watch = e => { const t = e.composedPath()[0]; if (t !== el && !el.contains(t)) watch.fields.add(t); }; \
      watch.fields = new Set(); doc[key] = { watch }; native(doc, 'addEventListener')('input', watch, true); } \
    let prefix = ''; \
    if (field) { \
        el[Symbol.for('browser-control-mcp.fill-before')] = el.value; \
        let kept = append; \
        if (append) { try { el.setSelectionRange(el.value.length, el.value.length); } catch (e) { kept = false; prefix = el.value; } } \
        if (!kept) { \
            const value = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), 'value'); \
            if (value && value.set) { value.set.call(el, ''); } else { el.value = ''; } \
            el.dispatchEvent(new Event('input', { bubbles: true })); \
        } \
    } else { \
        const doc = el.ownerDocument, range = native(doc, 'createRange')(), selection = native(doc, 'getSelection')(); \
        range.selectNodeContents(el); \
        if (append) { \
            el[Symbol.for('browser-control-mcp.fill-before')] = textOf(el); \
            const walker = native(doc, 'createTreeWalker')(el, 4); let last = null; \
            while (walker.nextNode()) last = walker.currentNode; \
            if (last) range.setStart(last, last.length); \
            range.collapse(!!last); \
        } \
        selection.removeAllRanges(); selection.addRange(range); \
        if (!append && text === '' && el.textContent !== '') native(doc, 'execCommand')('delete'); \
    } \
    return { status: 'ready', prefix, keys: field ? [] : keys, multiline: !(el instanceof W.HTMLInputElement) };";

/// What the element matching `selector` holds after `text` was typed:
/// `{status: 'missing'}` or `{status: 'done', matches, empty, lost, others}`
/// (the value itself never leaves the page, as it may be a password);
/// `others`: how many other fields the page moved the focus to took part
/// of the text (a code input moving to its next box, #177); `lost`: the
/// focus went to nothing (the `<body>`) while typing and no other field
/// took any text, so the rest of the text went nowhere (a field that blurs
/// itself, #170). `change` is the
/// browser's, when the field loses focus, as for a user; but a window
/// without focus (Firefox headless, a background window) fires no blur, so
/// there an input or textarea whose value differs from the one the
/// preparation found gets `change` here.
pub fn fill_result(selector: &str, text: &str, mode: FillMode) -> String {
    let body = format!(
        "if (custom) return {{ status: 'done', unchecked: true, append }}; \
             const W = viewOf(el); \
             const field = el instanceof W.HTMLInputElement || el instanceof W.HTMLTextAreaElement; \
             const value = field ? el.value : textOf(el); \
             const before = el[{FILL_BEFORE}]; delete el[{FILL_BEFORE}]; \
             if (field && !native(el.ownerDocument, 'hasFocus')() && value !== before) el.dispatchEvent(new Event('change', {{ bubbles: true }})); \
             const expected = append ? (before || '') + text : text; \
             const rejected = text !== '' && value === (append ? (before || '') : ''); \
             const lines = field ? value : (el.innerText || '').replace(/\\u00A0/g, ' ').replace(/\\n+$/, ''); \
             const matches = value === expected || lines === expected; \
             const doc = el.ownerDocument, watched = doc[{FILL_ELSEWHERE}]; delete doc[{FILL_ELSEWHERE}]; \
             if (watched) native(doc, 'removeEventListener')('input', watched.watch, true); \
             const others = watched ? watched.watch.fields.size : 0; \
             const active = native(doc, 'activeElement'), lost = others === 0 && (!active || active === native(doc, 'body')); \
             return {{ status: 'done', matches, empty: value === '', rejected, append, lost, others }};"
    );
    fill_snippet(selector, text, mode, &body)
}

/// Inserts each character of `text` in the focused element, as text
/// rather than as a key: how Firefox inserts the characters `fill_input`
/// does not type (a tab, a newline in a one-line field), for which Chrome
/// has `Input.insertText` and BiDi no command. The browser's own editing
/// command, so the field takes the character as typed text and the page
/// gets one `input` per character (no `beforeinput`: Firefox fires none
/// for a command), without a keydown, keypress or keyup. The command
/// belongs to the document that holds the focused element: the focus is
/// followed into same-origin iframes.
pub fn insert_text(text: &str) -> String {
    format!(
        "(() => {{ {NATIVE} let doc = document; const focused = () => native(doc, 'activeElement'); \
         for (let frame = focused(); frame && frame.contentDocument; frame = focused()) doc = frame.contentDocument; \
         for (const c of {}) native(doc, 'execCommand')('insertText', false, c); }})()",
        string_literal(text)
    )
}

/// Most characters of HTML `inspect_dom` returns without a query: the
/// whole document of a large page would flood the agent, and a reply over
/// 256 MB closes the browser connection.
pub const DOM_MAX_CHARS: usize = 100_000;

/// Most characters of context on each side of an `inspect_dom` match.
pub const DOM_MAX_CONTEXT: usize = 10_000;

/// Most iframes `inspect_dom` reads into the document (and how deep).
const DOM_MAX_FRAMES: usize = 20;
const DOM_MAX_FRAME_DEPTH: usize = 3;

/// Declares `serialize(doc, depth)` and `state`: the HTML of `doc`'s root
/// with its open shadow roots (`getHTML` with `shadowRoots`, written as
/// `<template shadowrootmode>`; `outerHTML` left them out), followed by
/// each same-origin iframe's document after an `<!-- iframe src: -->`
/// comment. `state.skipped` counts the iframes another origin keeps out.
fn serialize_document() -> String {
    format!(
        "{NATIVE} {COMPOSED} const state = {{ frames: 0, skipped: 0 }}; \
         const serialize = (doc, depth) => {{ \
           const top = native(doc, 'documentElement'); \
           const roots = openRoots(doc); \
           let html = top.outerHTML; \
           if (typeof top.getHTML === 'function') {{ \
             const shell = top.cloneNode(false).outerHTML, close = shell.lastIndexOf('</'); \
             html = shell.slice(0, close) + top.getHTML({{ shadowRoots: roots }}) + shell.slice(close); \
           }} \
           const frames = [doc, ...roots].flatMap(scope => Array.from(native(scope, 'querySelectorAll')('iframe, frame'))); \
           for (const frame of frames) {{ \
             let innerDoc = null; \
             try {{ innerDoc = frame.contentDocument; }} catch (e) {{}} \
             if (!innerDoc || !native(innerDoc, 'documentElement')) {{ state.skipped++; continue; }} \
             if (depth >= {DOM_MAX_FRAME_DEPTH} || state.frames >= {DOM_MAX_FRAMES}) continue; \
             state.frames++; \
             html += '\\n<!-- iframe ' + (frame.getAttribute('src') || 'about:blank') + ': -->\\n' + serialize(innerDoc, depth + 1); \
           }} \
           return html; \
         }};"
    )
}

/// `inspect_dom`'s search and cut, run in the page so only the result
/// crosses the connection: `{total, html}` without a query (at most
/// [`DOM_MAX_CHARS`]), else `{total, found, position, context}` with
/// positions in characters, both with `skipped_frames` (iframes of
/// another origin, which cannot be read). The text searched is the top
/// document with its open shadow roots, then each same-origin iframe's.
pub fn dom_query(query: Option<&str>, before: usize, after: usize) -> String {
    let query = query.map_or_else(|| "null".to_string(), string_literal);
    let (before, after) = (before.min(DOM_MAX_CONTEXT), after.min(DOM_MAX_CONTEXT));
    let serialize = serialize_document();
    format!(
        "(() => {{ {serialize} {SLICE_TEXT} const html = serialize(document, 0); const query = {query}; \
         const skipped_frames = state.skipped; \
         if (query === null) return {{ total: html.length, html: bcmSlice(html, 0, {DOM_MAX_CHARS}), skipped_frames }}; \
         const position = html.indexOf(query); \
         if (position < 0) return {{ total: html.length, found: false, skipped_frames }}; \
         const context = bcmSlice(html, position - {before}, position + query.length + {after}); \
         return {{ total: html.length, found: true, position, context, skipped_frames }}; }})()"
    )
}

/// What `wait_for` checks; a `None` is not checked.
pub struct WaitConditions<'a> {
    /// Text the page's visible text must contain.
    pub text: Option<&'a str>,
    /// Text the page's visible text must no longer contain.
    pub text_gone: Option<&'a str>,
    /// CSS selector whose first match must be in `state`.
    pub selector: Option<&'a str>,
    /// `visible`, `hidden`, `attached` or `detached`.
    pub state: &'a str,
    /// Text the tab's URL must contain.
    pub url: Option<&'a str>,
}

/// One check of `wait_for`'s conditions, so only booleans cross the
/// connection: `{href, text?, text_gone?, selector?, url?}`, each key
/// present when checked and `true` when its condition holds; `matches`,
/// how many elements a CSS selector matches, when the first of them is
/// not visible yet (the timeout then says only the first counts). The text is
/// the visible text (`innerText`) of the top document, its open shadow
/// roots and its same-origin iframes, as `inspect_dom` reads them: in a
/// shadow root, its rendered elements' and its own rendered text nodes'
/// (#311: a text node of the root was never seen, and a hidden element's
/// text was, `innerText` giving all the text of an element not rendered);
/// not the text of a hidden `<body>` or iframe, nor of a root whose host
/// is in, or has, hidden contents (`COMPOSED`); a document without a
/// body (an SVG image in an iframe) is read as a root is;
/// the selector is matched in the top document, as the input tools do.
pub fn wait_check(wanted: &WaitConditions) -> String {
    let literal = |value: Option<&str>| value.map_or_else(|| "null".to_string(), string_literal);
    format!(
        "(() => {{ const text = {}, gone = {}, selector = {}, state = {}, url = {}; {NATIVE} {RESOLVE} {COMPOSED} {WAIT_CHECK} }})()",
        literal(wanted.text),
        literal(wanted.text_gone),
        literal(wanted.selector),
        string_literal(wanted.state),
        literal(wanted.url),
    )
}

const WAIT_CHECK: &str = "const texts = []; \
    const read = (doc, depth) => { \
        const roots = openRoots(doc); \
        const body = native(doc, 'body'), top = body || native(doc, 'documentElement'); \
        if (body && rendered(top, styleOf(top).display === 'contents')) texts.push(top.innerText); \
        const shown = text => { const range = native(doc, 'createRange')(); range.selectNodeContents(text); return range.getClientRects().length > 0; }; \
        const collect = (node, seen) => { for (const child of node.childNodes) { \
            if (child.nodeType === 3) { if (shown(child) && seen()) texts.push(child.textContent); continue; } \
            if (child.nodeType !== 1 || ['STYLE', 'SCRIPT', 'TEMPLATE'].includes(tagOf(child))) continue; \
            if (child.getClientRects().length > 0) texts.push('innerText' in child ? child.innerText : child.textContent); \
            else if (styleOf(child).display === 'contents') collect(child, seen); \
        } }; \
        for (const shadow of roots) { let away = null; \
            collect(shadow, () => { if (away === null) away = hidesContents(shadow.host) || inHiddenContents(shadow.host); return !away; }); } \
        if (!body && top) collect(top, () => true); \
        if (depth >= 3) return; \
        for (const frame of [doc, ...roots].flatMap(scope => Array.from(native(scope, 'querySelectorAll')('iframe, frame')))) { \
            let innerDoc = null; try { innerDoc = frame.contentDocument; } catch (e) {} \
            const seen = !frame.checkVisibility || frame.checkVisibility({ visibilityProperty: true }) && !hidesContents(frame); \
            if (seen && innerDoc && native(innerDoc, 'documentElement')) read(innerDoc, depth + 1); \
        } \
    }; \
    if (text !== null || gone !== null) read(document, 0); \
    const all = texts.join('\\n'); \
    const out = { href: location.href }; \
    if (text !== null) out.text = all.includes(text); \
    if (gone !== null) out.text_gone = !all.includes(gone); \
    if (selector !== null) { \
        const el = resolve(selector); \
        const shown = !!el && Array.from(el.getClientRects()).some(r => r.width > 0 && r.height > 0) \
            && viewOf(el).getComputedStyle(el).visibility === 'visible'; \
        out.selector = { attached: !!el, detached: !el, visible: shown, hidden: !shown }[state]; \
        if (state === 'visible' && el && !shown && !selector.includes('>>>')) \
            try { out.matches = native(document, 'querySelectorAll')(selector).length; } catch (e) {} \
    } \
    if (url !== null) out.url = location.href.includes(url); \
    return out;";

/// The box of the document in CSS pixels, `{x, y, width, height}`, what a
/// full-page capture covers ([`PAGE_BOX`]).
pub(crate) fn document_box() -> String {
    format!("(() => {{ {NATIVE} {PAGE_BOX} return pageBox(window); }})()")
}

/// `pageWindows(win)`: the window `win` and every window under it, at any
/// depth, each once: the browser's own frames of each window (`win[i]`
/// up to `win.length`: the `<iframe>`, `<frame>`, `<object>` and `<embed>`
/// documents of its document, readable or not), and the frames of the
/// open shadow roots of each document it can read, which the browser
/// leaves out of `win.length`. Not reached: the frames of closed shadow
/// roots and of the shadow roots of a frame of another origin, and, on
/// Chrome, an `<embed>`'s in a shadow root (no `contentWindow`, no
/// `getSVGDocument()`). #333: the iframes and frames of each document were
/// counted, without its `<object>` and `<embed>` documents. Declared after
/// [`COMPOSED`] (it uses `openRoots`).
const PAGE_WINDOWS: &str = "const pageWindows = top => { \
    const found = [top], seen = new Set(found); \
    const add = win => { if (win && !seen.has(win)) { seen.add(win); found.push(win); } }; \
    const windowOf = el => { if (el.contentWindow) return el.contentWindow; \
        try { const doc = el.getSVGDocument && el.getSVGDocument(); return doc && native(doc, 'defaultView'); } catch (e) { return null; } }; \
    for (let at = 0; at < found.length; at++) { \
        const win = found[at]; let doc = null; \
        for (let i = 0; i < win.length; i++) add(win[i]); \
        try { doc = win.document; } catch (e) {} \
        if (doc) for (const shadow of openRoots(doc)) for (const el of shadow.querySelectorAll('iframe, frame, object, embed')) add(windowOf(el)); \
    } \
    return found; };";

/// The page's `Frames` metric on both browsers: the top window and every
/// window under it, each once: each window's own frames (`win[i]` up to
/// `win.length`, its `<object>` and `<embed>` documents too), and those
/// of the open shadow roots of each document the page can read, which
/// the browser leaves out of `win.length` (not those of closed shadow
/// roots, and on Chrome no `<embed>` in a shadow root, #333). Chrome's
/// own counter counts the
/// frames of the page's renderer process, more than one for a page
/// without frames, and 2 for a frame of another origin (#328).
pub fn page_frames() -> String {
    format!("(() => {{ {NATIVE} {COMPOSED} {PAGE_WINDOWS} return pageWindows(window).length; }})()")
}

/// What the page got so far of the mouse, or of the keyboard (`of_keys`):
/// `{events, all, windows}`. `events` has how many of each of the events that tell of a
/// press, of its release, of the release that drops what an HTML5 drag holds (`drop` only
/// where it is taken), and of a key. The browser counts them for each window as it
/// dispatches them, before they are heard (`performance.eventCounts`), and not those that
/// a script makes. Not `mousedown`, nor `mouseup`: a page that cancels `pointerdown` gets
/// neither, nor does a disabled control. `all` says that none goes to a window that the
/// page cannot read: the element under the mouse, or the focused one, is no frame of
/// another origin. `windows`, when each was made, tells its windows from those of another
/// page, which counts its own.
pub(crate) fn inputs_got(of_keys: bool) -> String {
    format!(
        "(() => {{ {NATIVE} \
    const windows = new Set(); let all = true; \
    const add = win => {{ if (!windows.has(win)) {{ windows.add(win); for (let i = 0; i < win.length; i++) add(win[i]); }} }}; \
    const enter = root => {{ \
        const at = {of_keys} ? [native(root, 'activeElement')] : native(root, 'querySelectorAll')(':hover'); \
        for (const el of at) {{ \
            if (!el) continue; \
            if (el.shadowRoot) enter(el.shadowRoot); \
            if (!['iframe', 'frame', 'object', 'embed'].includes(el.localName)) continue; \
            const shown = el.contentWindow; let doc = null; \
            try {{ doc = shown && shown.document; }} catch (e) {{}} \
            if (doc) {{ add(shown); enter(doc); }} else all = false; \
        }} \
    }}; \
    add(window); enter(document); \
    const events = {{ pointerdown: 0, pointerup: 0, drop: 0, dragend: 0, keydown: 0, keyup: 0 }}, made = []; \
    for (const win of windows) {{ \
        try {{ const its = win.performance; \
            for (const kind of Object.keys(events)) events[kind] += its.eventCounts.get(kind); \
            made.push(its.timeOrigin); }} catch (e) {{}} \
    }} \
    return {{ events, all, windows: made.join() }}; }})()"
    )
}

/// The page metrics JavaScript can read without injection (Firefox's
/// `get_performance_metrics`), named like Chrome's `Performance.getMetrics`
/// where they mean the same: `Nodes` (the nodes of the documents of the
/// page's windows it can read, the page's and those of its origin, and of
/// their open shadow roots, the roots included), `Frames` ([`page_frames`]),
/// `Resources` (resource timing entries) and `TransferSize` (bytes over
/// the network for the document and its resources, from resource timing).
/// Only the top document's direct children were counted, and no shadow
/// root (#325).
pub fn page_metrics() -> String {
    format!(
        "(() => {{ {NATIVE} {COMPOSED} {PAGE_WINDOWS} \
    let nodes = 0; \
    const windows = pageWindows(window); \
    for (const win of windows) {{ \
        let doc = null; try {{ doc = win.document; }} catch (e) {{}} \
        if (!doc) continue; \
        for (const scope of [doc, ...openRoots(doc)]) {{ \
            nodes++; \
            const walker = native(doc, 'createTreeWalker')(scope, NodeFilter.SHOW_ALL); \
            for (let node = walker.nextNode(); node; node = walker.nextNode()) nodes++; \
        }} \
    }} \
    const resources = performance.getEntriesByType('resource'); \
    const timed = resources.concat(performance.getEntriesByType('navigation')); \
    const transfer = timed.reduce((sum, e) => sum + (e.transferSize || 0), 0); \
    return {{ Nodes: nodes, Frames: windows.length, Resources: resources.length, TransferSize: transfer }}; \
}})()"
    )
}

/// The page-load vitals the Web Performance APIs give (Firefox's
/// `profile_page_performance`), in ms since the navigation started: DCL and
/// load from navigation timing, FCP from paint timing, LCP from a buffered
/// `largest-contentful-paint` observer (`null` when not reported), plus
/// whether the browser has the Long Tasks API.
pub const PAGE_VITALS: &str = "(() => { \
    const nav = performance.getEntriesByType('navigation')[0]; \
    const fcp = performance.getEntriesByName('first-contentful-paint')[0]; \
    const types = (window.PerformanceObserver && PerformanceObserver.supportedEntryTypes) || []; \
    let lcp = null; \
    if (types.includes('largest-contentful-paint')) { \
        const observer = new PerformanceObserver(() => {}); \
        observer.observe({ type: 'largest-contentful-paint', buffered: true }); \
        const entries = observer.takeRecords(); observer.disconnect(); \
        if (entries.length) lcp = entries[entries.length - 1].startTime; \
    } \
    return { \
        dom_content_loaded_ms: nav && nav.domContentLoadedEventEnd > 0 ? nav.domContentLoadedEventEnd : null, \
        load_event_ms: nav && nav.loadEventEnd > 0 ? nav.loadEventEnd : null, \
        first_contentful_paint_ms: fcp ? fcp.startTime : null, \
        largest_contentful_paint_ms: lcp, \
        lcp_supported: types.includes('largest-contentful-paint'), \
        long_tasks_supported: types.includes('longtask'), \
    }; \
})()";

pub use super::top_level_await::{async_form, has_top_level_await, with_top_level_await};

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The Rust sources under `folder`.
    fn sources(folder: &std::path::Path) -> Vec<std::path::PathBuf> {
        let entries = std::fs::read_dir(folder).unwrap();
        let paths = entries.map(|entry| entry.unwrap().path());
        paths
            .flat_map(|path| match path.is_dir() {
                true => sources(&path),
                false => vec![path],
            })
            .filter(|path| path.extension().is_some_and(|kind| kind == "rs"))
            .collect()
    }

    /// The string literals of the Rust `source`, without its comments and
    /// its test module.
    fn literals(source: &str) -> Vec<&str> {
        let mut rest = source.split("mod tests {").next().unwrap();
        let mut found = Vec::new();
        while let Some(at) = rest.find(['"', '/', '\'']) {
            let (before, token) = rest.split_at(at);
            let mut end = 1;
            if token.starts_with("//") {
                end = token.find('\n').unwrap_or(token.len());
            } else if token.starts_with("'\"'") {
                end = 3;
            } else if let Some(text) = token.strip_prefix('"') {
                let (literal, close) = literal(before, text);
                found.push(literal);
                end += literal.len() + close;
            }
            rest = &token[end..];
        }
        found
    }

    /// The literal whose text starts `text`, after `before` (its `r#` when it
    /// is a raw one), and the length of what closes it.
    fn literal<'a>(before: &str, text: &'a str) -> (&'a str, usize) {
        let prefix = before.trim_end_matches('#');
        let close = format!("\"{}", "#".repeat(before.len() - prefix.len()));
        let mut escaped = false;
        let end = match prefix.ends_with('r') {
            true => text.find(&close),
            false => text.find(|c| {
                let ends = c == '"' && !escaped;
                escaped = c == '\\' && !escaped;
                ends
            }),
        };
        (&text[..end.unwrap()], close.len())
    }

    /// What `script` reads of a document, or of what may be one by its name,
    /// as a property of it (`doc.body`, `el.getRootNode().activeElement`).
    fn direct_reads(script: &str) -> Vec<&str> {
        let read = |(dot, _): (usize, &str)| {
            let after = &script[dot + 1..];
            let part = |c: char| !c.is_ascii_alphanumeric() && c != '_';
            let owner = script[..dot].trim_end_matches('?');
            let owner = owner.strip_suffix("()").unwrap_or(owner);
            let name = owner.rsplit(part).next()?;
            let document = [
                "document",
                "doc",
                "root",
                "scope",
                "parentNode",
                "getRootNode",
            ]
            .contains(&name)
                || name.ends_with("Document")
                || name.ends_with("Doc");
            let property = after.split(part).next()?;
            (document && !property.is_empty())
                .then(|| &script[owner.len() - name.len()..dot + 1 + property.len()])
        };
        script.match_indices('.').filter_map(read).collect()
    }

    /// #459: what reads something among the page's scripts names none of theirs,
    /// whatever its strings and its expressions hold.
    #[test]
    fn a_read_of_the_page_is_told_the_names_it_has() {
        // Given a script that names two globals beside strings, one of which
        // holds the other kind of quote, and regular expressions
        let script = "const cut = v => \"'\" + v + \"'\"; / Map['/]$/.test(cut) ? '\\'Set' : Math.min(a / b, WeakMap)";
        // When its names are asked
        let named = names(script);
        // Then they are those the code has
        let words = [
            "const", "cut", "v", "v", "test", "cut", "Math", "min", "a", "b", "WeakMap",
        ];
        assert_eq!(named, words);
        // And only what declares the browser's own may name them
        assert_names_no_global(concat!(
            "() => { ",
            builtins!(),
            " return Array.isArray(1); }"
        ));
        for theirs in [script, "() => Array.isArray(1)", "() => window.JSON"] {
            let told = std::panic::catch_unwind(|| assert_names_no_global(theirs));
            assert!(told.is_err(), "{theirs}");
        }
    }

    /// #426: an element named like a property of `document` takes its place
    /// (`<img name=body>`), so no snippet of the sources reads a document but
    /// through `native`.
    #[test]
    fn documents_are_read_through_native() {
        // Given scripts that read one directly, which are told
        for (script, read) in [
            ("const b = doc.body;", "doc.body"),
            ("frame.contentDocument?.title", "contentDocument?.title"),
            (
                "el.getRootNode().activeElement",
                "getRootNode().activeElement",
            ),
            ("el.ownerDocument.defaultView", "ownerDocument.defaultView"),
        ] {
            assert_eq!(direct_reads(script), [read], "{script}");
        }
        // When the string literals of the sources are looked at
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut seen = 0;
        for path in sources(&folder) {
            let source = std::fs::read_to_string(&path).unwrap().replace('\r', "");
            for literal in literals(&source) {
                seen += usize::from(literal.contains("native("));
                // A message of the server's, not a script
                let literal = literal.replace("no WebMCP API (document.modelContext)", "");
                // Then none does
                let reads = direct_reads(&literal);
                assert!(reads.is_empty(), "{}: {reads:?}", path.display());
            }
        }
        assert!(seen > 30, "{seen} snippets were looked at");
    }

    /// #443 (Firefox): the snippet that finds an element for the developer
    /// tools leaves it on the document as the page's scripts see it, where
    /// nothing lists it, and names nothing of theirs.
    #[test]
    fn an_element_is_handed_over_to_the_pages_scripts() {
        let script = hand_over("#a", "the \"key\"");
        assert!(script.contains("resolve(\"#a\")"), "{script}");
        let left = r#"Object.defineProperty(window.wrappedJSObject.document, "the \"key\"", { value: el, configurable: true }); return true;"#;
        assert!(script.contains(left), "{script}");
        assert!(script.contains("return false"), "{script}");
    }

    /// #439: one place scrolls an element into view, as Firefox needs more
    /// than the call on a page that snaps.
    #[test]
    fn elements_are_scrolled_into_view_in_one_place() {
        // Given the string literals of the sources
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let sources = sources(&folder).into_iter();
        let calls: usize = sources
            .map(|path| std::fs::read_to_string(path).unwrap())
            .map(|source| {
                literals(&source)
                    .join("\n")
                    .matches("scrollIntoView")
                    .count()
            })
            .sum();
        // Then the helper alone calls `scrollIntoView`
        assert_eq!((calls, INTO_VIEW.matches("scrollIntoView").count()), (1, 1));
        // And each snippet that scrolls to an element has it, once
        for snippet in [
            scroll_into_view("#a"),
            click_point("#a"),
            element_box("#a", None),
            prepare_fill("#a", "x", FillMode::Replace),
            frame_owner("e1", true, ""),
        ] {
            assert_eq!(snippet.matches(INTO_VIEW).count(), 1, "{snippet}");
            assert_eq!(snippet.matches("intoView(").count(), 1, "{snippet}");
        }
        assert!(!frame_owner("e1", false, "").contains("intoView"));
    }

    /// #439: on Firefox the snapping of the tab's page, the topmost one a
    /// frame's script reaches, is off for the scroll, by its root's inline
    /// style, and the page is then asked for the same place with it on.
    #[test]
    fn a_page_that_snaps_does_not_while_an_element_is_scrolled_to() {
        let steps = [
            "while (top.frameElement) top = viewOf(top.frameElement);",
            "native(top.document, 'documentElement')",
            "!('scrollMaxX' in top)",
            "scrollSnapType === 'none') return go();",
            "style.setProperty(snap, 'none', 'important');",
            "try { go(); } finally {",
            "const there = { left: by.scrollLeft, top: by.scrollTop, behavior: 'instant' };",
            "style.setProperty(snap, ...was);",
            "if (had === null) page.removeAttribute('style');",
            "by.scrollTo(there);",
        ];
        let at = steps.map(|step| {
            let found = INTO_VIEW.find(step);
            found.unwrap_or_else(|| panic!("{step}: {INTO_VIEW}"))
        });
        assert!(at.is_sorted(), "{at:?}");
        // The page's policy may refuse the text of the attribute
        assert!(!INTO_VIEW.contains("setAttribute"));
    }

    /// The snippets that read a document, or what is in one.
    pub(crate) fn snippets() -> Vec<String> {
        use crate::handler::audit::AuditPageTool;
        use crate::handler::frames::{FrameTables, TabRefs};
        let fill =
            |snippet: fn(&str, &str, FillMode) -> String| snippet("#a", "x", FillMode::Append);
        let limits = crate::util::outline::SNAPSHOT_LIMITS;
        let audit = serde_json::from_str::<AuditPageTool>("{}");
        let tables = FrameTables::default();
        vec![
            scroll_into_view("#a"),
            click_point("#a"),
            element_box("#a", None),
            fill(prepare_fill),
            fill(fill_result),
            fill_dispatch("#a", "x"),
            focus("#a"),
            file_input("#a"),
            insert_text("x"),
            frame_owner("e1", true, ""),
            frame_origin("e1"),
            frame_at((1.0, 2.0)),
            in_two_documents("#a", "#b"),
            drag_arm("#a"),
            html5_drag(&[(1.0, 2.0)], 40),
            animations_done(),
            pointer_seen(),
            dom_query(None, 1, 1),
            page_frames(),
            page_metrics(),
            inputs_got(false),
            inputs_got(true),
            crate::util::outline::snapshot(Some("#a"), None, limits, 0),
            crate::util::outline::changes_read(0),
            crate::util::outline::find(Some("x"), None, 0),
            crate::handler::insights::snippet(None),
            crate::handler::css_styles::sheet_lookup("document", &[]),
            LOADED.to_string(),
            document_box(),
            audit.unwrap().snippet(TabRefs::page(&tables, None)),
            crate::handler::issues::locate_function(0),
            crate::handler::issues::TAG_FUNCTION.to_string(),
        ]
    }

    /// #426: each snippet declares `native` once: twice does not compile, and
    /// without it the first read of the document throws.
    #[test]
    fn snippets_declare_native_once() {
        for snippet in snippets() {
            assert_eq!(snippet.matches(NATIVE).count(), 1, "{snippet}");
        }
    }

    /// #266, #268: the text the server cuts in the page is cut between
    /// surrogate pairs (half of an emoji's pair is a lone surrogate, which
    /// the browser connection cannot carry): each snippet that cuts text
    /// declares `bcmSlice` and cuts with it, at both ends of a window.
    #[test]
    fn text_is_cut_between_surrogate_pairs() {
        assert!(
            SLICE_TEXT
                .contains("if (to < s.length && half(to - 1, 0xD800) && half(to, 0xDC00)) to--;")
                && SLICE_TEXT.contains(
                    "if (from > 0 && half(from, 0xDC00) && half(from - 1, 0xD800)) from++;"
                ),
            "{SLICE_TEXT}"
        );
        let cuts = [
            (
                web_storage("get", "local", None, None),
                "bcmSlice(v, 0, 2000)",
            ),
            (dom_query(None, 0, 0), "bcmSlice(html, 0, 100000)"),
            (
                dom_query(Some("q"), 5, 5),
                "bcmSlice(html, position - 5, position + query.length + 5)",
            ),
            (
                crate::util::outline::snapshot(
                    None,
                    None,
                    crate::util::outline::SNAPSHOT_LIMITS,
                    0,
                ),
                "bcmSlice(text, 0, max - 1)",
            ),
            (
                crate::handler::insights::snippet(None),
                "bcmSlice(text, 0, 149)",
            ),
            (
                crate::backend::bidi::page::DESCRIBE_FUNCTION.to_string(),
                "bcmSlice(s, 0, 999)",
            ),
            (
                crate::handler::issues::TAG_FUNCTION.to_string(),
                "bcmSlice(tag, 0, 149)",
            ),
        ];
        for (snippet, cut) in cuts {
            assert!(
                snippet.contains(SLICE_TEXT) && snippet.contains(cut),
                "{cut}: {snippet}"
            );
            assert!(
                !snippet.contains(".slice(0, 2000)") && !snippet.contains("html.slice("),
                "{snippet}"
            );
        }
    }

    /// The argument of `resolve(..)` in `expression`, parsed back as JSON.
    fn embedded_selector(expression: &str) -> String {
        let call = "const el = resolve(";
        let start = expression.find(call).unwrap() + call.len();
        let mut values = serde_json::Deserializer::from_str(&expression[start..]).into_iter();
        let selector: String = values.next().unwrap().unwrap();
        // The literal must end right where the call does.
        assert!(expression[start + values.byte_offset()..].starts_with(");"));
        selector
    }

    /// SEC-06: Selectors cannot break out of the JavaScript string.
    #[test]
    fn selector_is_embedded_as_one_json_string() {
        // Given a selector crafted to close the string and run code
        let selector = r#"a\"); window.__pwned = 1; (""#;
        // When each snippet embeds it
        for expression in [
            scroll_into_view(selector),
            click_point(selector),
            prepare_fill(selector, selector, FillMode::Replace),
            fill_result(selector, selector, FillMode::Replace),
        ] {
            // Then it is one JSON string literal that parses back to the original
            assert_eq!(embedded_selector(&expression), selector, "{expression}");
        }
    }

    /// #408: an element is told from its contents, which it can hide by
    /// `content-visibility` where the browsers apply it, or as a closed
    /// `<details>` (but its summary); #414: an HTML element's tag is in
    /// upper case also in an XHTML document.
    #[test]
    fn hidden_contents_and_tags_are_told_in_one_place() {
        for needle in [
            "node.namespaceURI === 'http://www.w3.org/1999/xhtml' ? node.localName.toUpperCase() : node.tagName;",
            "style.contentVisibility === 'hidden' && (BOXES.includes(style.display)",
            "const BOXES = ['block', 'inline-block', 'flow-root', 'list-item', 'flex', 'inline-flex', 'grid', 'inline-grid'];",
            "styleOf(node, '::details-content').contentVisibility",
            "node.querySelector(':scope > summary')",
            "if (!shownChildren(up, [n]).length) return true;",
            "tagOf(node) === 'SLOT'",
        ] {
            assert!(COMPOSED.contains(needle), "{needle}");
        }
    }

    /// #348: scroll's `in_view` is cut by the ancestors that clip the
    /// element, found with the flat tree's walk, not by the viewport alone.
    #[test]
    fn scroll_cuts_the_view_by_the_clipping_ancestors() {
        let expression = scroll_into_view("#clipped");
        assert!(expression.contains(COMPOSED), "{expression}");
        assert!(expression.contains("inView(el, el.getBoundingClientRect(), win)"));
        for clip in ["flatParent(el)", "s.overflowX !== 'visible'", "paints(s)"] {
            assert!(IN_VIEW.contains(clip), "{clip}");
        }
        assert!(!IN_VIEW.contains("parentElement"), "{IN_VIEW}");
    }

    /// #444: an element that a carousel went back from is asked for in the
    /// middle, and only then: another would be moved sideways for nothing.
    #[test]
    fn scroll_asks_for_the_middle_when_the_element_is_not_shown() {
        let expression = scroll_into_view("#slide");
        let first = expression.find("let in_view = shown();").unwrap();
        let middle = "in_view = in_view || shown({ inline: 'center' });";
        assert!(expression.find(middle).is_some_and(|then| first < then));
    }

    /// AUD-IN-27: inspect_dom searches and cuts in the page; the query
    /// reaches JavaScript as one string literal.
    #[test]
    fn dom_query_cuts_in_the_page() {
        let query = r#"a"); window.__pwned = 1; ("#;
        let expression = dom_query(Some(query), 10, 20);
        assert!(expression.contains("outerHTML"), "{expression}");
        assert!(expression.contains(&string_literal(query)), "{expression}");
        assert!(
            expression.contains(&DOM_MAX_CHARS.to_string()),
            "{expression}"
        );
        assert!(dom_query(None, 1, 1).contains("const query = null;"));
    }

    /// AUD-IN-24: the serialized document includes open shadow roots
    /// (`getHTML` with `shadowRoots`) and same-origin iframes, and counts
    /// the iframes it cannot read.
    #[test]
    fn dom_query_includes_shadow_roots_and_frames() {
        let expression = dom_query(None, 1, 1);
        assert!(
            expression.contains("getHTML({ shadowRoots: roots })"),
            "{expression}"
        );
        assert!(expression.contains("contentDocument"), "{expression}");
        assert!(expression.contains("<!-- iframe "), "{expression}");
        assert!(expression.contains("skipped_frames"), "{expression}");
    }

    /// AUD-IN-11: `change` comes from the browser when the field loses
    /// focus; in a window without focus (no blur ever comes: Firefox
    /// headless) the check fires it for a field whose value changed.
    #[test]
    fn fill_fires_change_when_the_value_changed() {
        let prepare = prepare_fill("#q", "x", FillMode::Replace);
        assert!(
            prepare.contains(&format!("el[{FILL_BEFORE}] = ")),
            "{prepare}"
        );
        let check = fill_result("#q", "x", FillMode::Replace);
        assert!(check.contains(&format!("el[{FILL_BEFORE}]")), "{check}");
        assert!(
            check.contains("new Event('change', { bubbles: true })"),
            "{check}"
        );
        assert!(
            check.contains("!native(el.ownerDocument, 'hasFocus')() && value !== before"),
            "{check}"
        );
    }

    /// ISSUE-3: every element snippet resolves its selector through the
    /// piercing resolver: `>>>` descends into an open shadow root or a
    /// same-origin iframe's document, and anything else throws naming it.
    #[test]
    fn element_snippets_pierce_shadow_roots_and_frames() {
        // Given the snippets of every element tool
        let wanted = WaitConditions {
            text: None,
            text_gone: None,
            selector: Some("#fr >>> #b"),
            state: "visible",
            url: None,
        };
        for expression in [
            scroll_into_view("#a"),
            click_point("#a"),
            prepare_fill("#a", "x", FillMode::Replace),
            fill_result("#a", "x", FillMode::Replace),
            wait_check(&wanted),
        ] {
            // Then each declares the resolver and none queries the document directly
            assert!(expression.contains(RESOLVE), "{expression}");
            assert!(
                !expression.contains("document.querySelector("),
                "{expression}"
            );
        }
        // And fields are recognised by their own window's classes (an
        // iframe's input is not an instance of the top window's)
        for expression in [
            prepare_fill("#a", "x", FillMode::Replace),
            fill_result("#a", "x", FillMode::Replace),
        ] {
            assert!(expression.contains("const W = viewOf(el);"));
            assert!(!expression.contains("instanceof HTML"), "{expression}");
        }
        assert!(RESOLVE.contains("target.split('>>>')"));
        assert!(RESOLVE.contains("el.shadowRoot") && RESOLVE.contains("el.contentDocument"));
        assert!(RESOLVE.contains("is neither an open shadow host nor a same-origin iframe"));
        assert_eq!(PIERCE, ">>>");
    }

    /// ISSUE-4: a ref from `snapshot` is told from CSS and resolves through
    /// the page's ref map, the one `snapshot` fills.
    #[test]
    fn refs_resolve_through_the_snapshot_map() {
        for selector in ["e1", "e12", " e305 "] {
            assert!(is_ref(selector), "{selector}");
        }
        for selector in ["e", "em", "#e12", "e12 > a", "e1-2", "button"] {
            assert!(!is_ref(selector), "{selector}");
        }
        assert!(RESOLVE.contains("found.isConnected"));
        assert!(ref_hint("e3").contains("take a new snapshot"));
        assert_eq!(ref_hint("#e3"), "");
    }

    /// AUD-IN-28: a selector the browser refuses that is Playwright's
    /// syntax or an XPath fails with the browser's error, what it is and
    /// what to give instead; only a refused part is looked at.
    #[test]
    fn refused_playwright_and_xpath_selectors_say_what_they_are() {
        // Given every element snippet, which resolves its selector so
        let snippet = click_point("button:has-text(\"Save\")");
        // Then a part querySelector throws on is looked at, and only then
        assert!(
            snippet.contains("try { return native(scope, 'querySelector')(part); } catch (e) {")
        );
        assert!(snippet.contains("el = bcmQuery(scope, part);"));
        // And Playwright's syntax and XPath are named, with what to use
        for said in [
            "is Playwright syntax, not CSS",
            "'XPath is not CSS'",
            "name the element by a ref from snapshot or find_in_snapshot, or by a CSS selector",
        ] {
            assert!(snippet.contains(said), "{said}");
        }
        // And any other refused selector throws the browser's error as it is
        assert!(snippet.contains("if (!why) throw e;"));
    }

    /// AUD-IN-29, AUD-IN-30: a point that reaches an ancestor is told apart
    /// from a cover, naming what takes no pointer events; a hidden or
    /// out-of-view control names its visible label.
    #[test]
    fn click_point_tells_an_unreachable_element_from_a_covered_one() {
        let snippet = click_point("#b");
        assert!(snippet.contains("if (!hit.contains(el)) return { status: 'covered'"));
        assert!(snippet.contains("return { status: 'unreachable', by: name(hit), off };"));
        // (the outermost of the element's chain that takes none: it is inherited)
        assert!(
            snippet.contains("if (win.getComputedStyle(node).pointerEvents !== 'none') break;")
        );
        assert!(snippet.contains("return { status: 'hidden', label: label() };"));
        assert!(snippet.contains("return { status: 'outside', label: label() };"));
        assert!(snippet.contains("const own = labels.find(shown);"));
        // A custom element has no `labels` there: they are asked whose they are
        assert!(snippet.contains(".filter(label => label.control === el)"));
    }

    /// ISSUE-3, #406: a click inside iframes is taken out to the top
    /// window, whose whole pixel it returns, and checked there and in each
    /// document on the way back down to the element.
    #[test]
    fn click_point_climbs_out_of_frames() {
        let expression = click_point("#fr >>> #b");
        for part in [
            "const [px, py] = outOf(frames, middle), points = [[Math.round(px), Math.round(py)]];",
            "const refusal = point => { let at = point; for (const { frame, into } of frames.slice().reverse()) {",
            "over !== frame",
            "at = into(at);",
            "const root = el.getRootNode(),",
            "const hit = native(root, 'elementFromPoint')(at[0], at[1]);",
        ] {
            assert!(expression.contains(part), "{part}: {expression}");
        }
    }

    /// #406: every snippet that takes a point out of a frame, or into it,
    /// goes through the one conversion, which has the frame's border,
    /// padding, transforms and zoom; none adds a frame's rect of its own.
    #[test]
    fn points_go_through_frames_by_one_conversion() {
        // Given each snippet with a point in a frame
        for snippet in [
            click_point("#a"),
            element_box("#a", None),
            drop_point("#a"),
            html5_drag(&[(1.0, 2.0)], 40),
            prepare_fill("#a", "x", FillMode::Replace),
            frame_origin("e3"),
            frame_at((1.0, 2.0)),
        ] {
            // Then it declares the conversion, once, and only that reads a
            // frame's rect
            assert_eq!(snippet.matches(FRAME_POINTS).count(), 1, "{snippet}");
            let rest = snippet.replace(FRAME_POINTS, "");
            assert!(!rest.contains("frame.getBoundingClientRect"), "{rest}");
            assert!(!rest.contains("frame.clientLeft"), "{rest}");
        }
        for part in [
            "px('borderLeftWidth') + px('paddingLeft')",
            "zoom = frame.currentCSSZoom || 1",
            "e.offsetX / zoom",
        ] {
            assert!(FRAME_POINTS.contains(part), "{part}");
        }
    }

    /// #224: the point is a whole pixel inside the element's box, which
    /// ends before its right and bottom edges: a 1×1 px box at (8, 8) is
    /// clicked at (8, 8), not at its rounded centre (9, 9), outside it.
    #[test]
    fn click_point_stays_inside_a_one_pixel_box() {
        // Given the click check of an element
        let expression = click_point("#b");
        // Then a rounded centre on the box's far edge steps back inside it
        assert!(
            expression.contains("c >= high && c - 1 >= low ? c - 1")
                && expression.contains("const middle = [mid(left, right), mid(top, bottom)];"),
            "{expression}"
        );
    }

    /// #311: in a shadow root, wait_for reads the text nodes of the root
    /// that are shown, and an element's text only when it is rendered.
    #[test]
    fn wait_check_reads_a_shadow_roots_shown_text() {
        let check = wait_check(&WaitConditions {
            text: Some("x"),
            text_gone: None,
            selector: None,
            state: "visible",
            url: None,
        });
        assert!(
            check.contains("if (child.nodeType === 3) { if (shown(child) && seen()) texts.push(child.textContent); continue; }"),
            "{check}"
        );
        assert!(
            check.contains("if (child.getClientRects().length > 0) texts.push('innerText' in child ? child.innerText : child.textContent);"),
            "{check}"
        );
        assert!(
            check.contains("for (const shadow of roots) { let away = null;"),
            "{check}"
        );
        // #408: nothing of what is hidden with its contents, nor of a
        // hidden body or iframe; #415: a document without a body is read
        for needle in [
            "hidesContents(shadow.host) || inHiddenContents(shadow.host)",
            "if (body && rendered(top, styleOf(top).display === 'contents')) texts.push(top.innerText);",
            "frame.checkVisibility({ visibilityProperty: true }) && !hidesContents(frame)",
            "if (!body && top) collect(top, () => true);",
        ] {
            assert!(check.contains(needle), "{needle}");
        }
    }

    /// ISSUE-2: wait_for's values reach JavaScript as JSON literals (`null`
    /// when not checked), and its text covers shadow roots and iframes.
    #[test]
    fn wait_check_embeds_values_as_literals() {
        // Given a text crafted to close the string, and no selector
        let text = r#"x", gone = 1; window.__pwned = 1; ""#;
        let wanted = WaitConditions {
            text: Some(text),
            text_gone: None,
            selector: None,
            state: "visible",
            url: Some("/home"),
        };
        // When the check is built
        let expression = wait_check(&wanted);
        // Then the text parses back whole and the rest are literals
        assert_eq!(embedded_text(&expression), text);
        assert!(
            expression
                .contains(", gone = null, selector = null, state = \"visible\", url = \"/home\";"),
            "{expression}"
        );
        assert!(
            expression.contains("const roots = openRoots(doc);"),
            "{expression}"
        );
        assert!(expression.contains("contentDocument"), "{expression}");
    }

    /// The `const text = <literal>;` of a fill snippet, parsed back as JSON.
    fn embedded_text(expression: &str) -> String {
        let start = expression.find("const text = ").unwrap() + "const text = ".len();
        let mut values = serde_json::Deserializer::from_str(&expression[start..]).into_iter();
        values.next().unwrap().unwrap()
    }

    /// FIX-07 / AUD-IN-08: fill_input empties the field it focused, and
    /// the text reaches JavaScript as one string literal.
    /// ISSUE-30: the drop point is measured without scrolling; Firefox's
    /// native dragstart is cancelled and the drag replayed along the path,
    /// dropping only where dragover was cancelled.
    #[test]
    fn drop_snippets() {
        let point = drop_point("#to");
        assert!(!point.contains("scrollIntoView"), "{point}");
        assert!(point.contains("return { status: 'outside' }"), "{point}");
        let arm = drag_arm("#fr >>> #card");
        // #463: one that is armed still goes first, whose press the page lost
        assert!(arm.contains("if (armed) armed.disarm();"), "{arm}");
        assert!(
            arm.contains("e.preventDefault(); e.stopImmediatePropagation();"),
            "{arm}"
        );
        let html5 = html5_drag(&[(1.0, 2.0), (3.0, 4.0)], 40);
        assert!(html5.contains("points = [[1.0,2.0],[3.0,4.0]]"), "{html5}");
        assert!(
            html5.contains("dropped = !fire(node, 'dragover', point)"),
            "{html5}"
        );
        assert!(
            html5.contains(
                "if (native(document, 'hidden') || !timers) await task(); else timers = await until(40, () => {}) !== null;"
            ),
            "{html5}"
        );
        // #400: in the document of the element dragged, its frame's too,
        // and through its open shadow roots
        assert!(arm.contains("win = el ? viewOf(el) : window"), "{arm}");
        assert!(
            html5.contains("deepestAt(doc, point[0], point[1])"),
            "{html5}"
        );
        // #401: the page's cancelled dragstart ends the drag
        assert!(
            html5
                .contains("if (!fire(source, 'dragstart', path[0])) return { status: 'refused' };"),
            "{html5}"
        );
    }

    /// ISSUE-33: the box of an element to capture is scrolled into view,
    /// taken out of the frames it is in and given in document coordinates.
    #[test]
    fn element_box_is_in_document_coordinates() {
        let expression = element_box("#chart", None);
        assert!(expression.contains("intoView(el, "), "{expression}");
        assert!(
            expression.contains("while (w.frameElement)"),
            "{expression}"
        );
        assert!(
            expression.contains("boxOut(framesOver(win), el.getBoundingClientRect())"),
            "{expression}"
        );
        assert!(
            expression.contains("const x = b.left + w.scrollX, y = b.top + w.scrollY"),
            "{expression}"
        );
    }

    /// ISSUE-89: nothing is scrolled for an element that is hidden or
    /// outside the page; otherwise the scroll positions are kept first,
    /// for RESTORE_SCROLL to put them back after the capture, and a box
    /// partly outside the page is cut to it.
    #[test]
    fn element_box_keeps_the_scroll_to_restore() {
        let expression = element_box("#chart", None);
        let at = |text: &str| {
            expression
                .find(text)
                .unwrap_or_else(|| panic!("{text}: {expression}"))
        };
        assert!(at("status: 'hidden'") < at("intoView(el, "));
        assert!(at(SCROLL_KEY) < at("intoView(el, "));
        // The windows are kept first, whatever the number of boxes
        assert!(at("saved.push([w, w.scrollX") < at("kept < 50"));
        // An element still outside once scrolled to is refused, the scroll
        // put back (one in a scrolled box was refused before scrolling)
        let (scrolled, outside) = (at("intoView(el, "), at("status: 'outside'"));
        assert!(scrolled < outside);
        assert!(
            expression[scrolled..outside]
                .contains("node.scrollTo({ left, top, behavior: 'instant' })")
        );
        // Put back at once, whatever the page's scroll-behavior
        assert!(RESTORE_SCROLL.contains("behavior: 'instant'"));
        // The page's bounds are those of a full-page capture
        assert!(expression.contains(PAGE_BOX) && document_box().contains(PAGE_BOX));
        assert!(expression.contains("cut: "), "{expression}");
        assert!(RESTORE_SCROLL.contains(SCROLL_KEY) && RESTORE_SCROLL.contains("scrollTo("));
    }

    /// ISSUE-38: date, time, range and colour inputs get their value set
    /// (typing goes into their segments or does nothing), checked against
    /// the format each expects.
    #[test]
    fn valued_inputs_are_set_not_typed() {
        let prepare = prepare_fill("#d", "2026-10-31", FillMode::Replace);
        assert!(
            prepare.contains("const VALUED = { date: 'YYYY-MM-DD'"),
            "{prepare}"
        );
        assert!(prepare.contains("setValue.call(el, text);"), "{prepare}");
        // A refused value leaves the old one in place
        assert!(
            prepare
                .contains("{ setValue.call(el, before); return { status: 'rejected', format }; }"),
            "{prepare}"
        );
        assert!(
            prepare.contains("return { status: 'rejected', format };"),
            "{prepare}"
        );
        assert!(
            prepare.contains("return { status: 'valued' };"),
            "{prepare}"
        );
        assert!(
            !prepare.contains("'number', 'date'"),
            "dates are no longer typed: {prepare}"
        );
        // #307: the events (and the focus) come from the second snippet
        let dispatch = fill_dispatch("#d", "2026-10-31");
        assert!(
            dispatch
                .contains("return { status: 'set', matches, value: matches ? null : el.value };"),
            "{dispatch}"
        );
    }

    /// #307: the preparation of a `<select>` or a value input runs no
    /// handler of the page (no event, no focus): a dialog a handler opens
    /// comes in the dispatch, once the value is in, so the fill can tell
    /// it from one that stopped the typing of a text.
    #[test]
    fn a_chosen_value_gets_its_events_apart() {
        let prepare = prepare_fill("#s", "b", FillMode::Replace);
        let branch = |from: &str, to: &str| {
            let start = prepare.find(from).unwrap();
            let length = prepare[start..].find(to).unwrap();
            prepare[start..start + length].to_string()
        };
        for branch in [
            branch("if (el instanceof W.HTMLSelectElement)", "status: 'chosen'"),
            branch("if (kind) {", "status: 'valued'"),
        ] {
            assert!(!branch.contains("dispatchEvent"), "{branch}");
            assert!(!branch.contains(".focus()"), "{branch}");
        }
        let dispatch = fill_dispatch("#s", "b");
        assert!(
            dispatch.contains(
                "if (el instanceof W.HTMLSelectElement) { fire(); return { status: 'selected'"
            ),
            "{dispatch}"
        );
        assert!(dispatch.contains("el.focus(); fire();"), "{dispatch}");
    }

    /// #364: a file input a disabled fieldset disables is disabled, as for
    /// the other input tools (`input.disabled` is only its own attribute).
    #[test]
    fn a_file_input_of_a_disabled_fieldset_is_disabled() {
        let check = file_input("#f");
        assert!(
            check.contains("if (input.matches(':disabled')) return { status: 'disabled'"),
            "{check}"
        );
    }

    /// ISSUE-37: the click check says whether the control is disabled
    /// (natively, through a disabled fieldset, or inside a disabled button):
    /// its click handler would never run.
    #[test]
    fn click_check_reports_disabled_controls() {
        let expression = click_point("#b");
        assert!(
            expression.contains(
                "const disabled = el.matches(':disabled') || !!el.closest('button:disabled');"
            ),
            "{expression}"
        );
        assert!(
            expression.contains(
                "return { status: 'ok', x, y, disabled, width: box.right - box.left, height: box.bottom - box.top };"
            ),
            "{expression}"
        );
    }

    /// ISSUE-24: the click check accepts the control's own label (or the
    /// element its aria-labelledby names) at the click point: clicking a
    /// label clicks its control.
    #[test]
    fn a_control_may_be_clicked_through_its_label() {
        let expression = click_point("#sw");
        assert!(expression.contains("el.labels"), "{expression}");
        assert!(expression.contains("aria-labelledby"), "{expression}");
        assert!(expression.contains("!labelOf(hit)"), "{expression}");
    }

    /// ISSUE-27: a frame selector (`f2e5`, `f2 >>> css`) resolves only in
    /// the document the server marked as that frame, without its prefix;
    /// elsewhere it names nothing. `f2-x` stays a custom element tag.
    #[test]
    fn frame_selectors_resolve_only_in_their_frame() {
        assert!(
            RESOLVE.contains(r"/^\s*f(\d+)(?:\s*>>>\s*([\s\S]*\S)|(e\d+))?\s*$/"),
            "{RESOLVE}"
        );
        assert!(RESOLVE.contains("if (String(window[Symbol.for('browser-control-mcp.frame')]) !== framed[1] || !(framed[2] || framed[3])) return null;"), "{RESOLVE}");
        assert_eq!(
            frame_mark(3),
            "window[Symbol.for('browser-control-mcp.frame')] = 3"
        );
        assert!(ref_hint("f2e5").contains("take a new snapshot"));
        assert!(ref_hint("f2-x").is_empty());
    }

    /// ISSUE-27: the iframe of a ref is scrolled into view only when asked
    /// (a snapshot moves nothing). #406: where its content shows is its
    /// corner and the steps across and down it, out of the frames over it.
    #[test]
    fn frame_owner_and_origin() {
        let quiet = frame_owner("e3", false, ".contentWindow");
        assert!(quiet.contains("const el = resolve(\"e3\")"), "{quiet}");
        assert!(!quiet.contains("scrollIntoView"), "{quiet}");
        assert!(quiet.ends_with("return el.contentWindow; })()"), "{quiet}");
        assert!(
            frame_owner("e3", true, "")
                .contains("intoView(el, { block: 'nearest', inline: 'nearest' });")
        );
        let origin = frame_origin("e3");
        assert!(
            origin.contains("const frames = [frameMap(el), ...framesOver(viewOf(el))];"),
            "{origin}"
        );
        assert!(
            origin.contains("across: along([step, 0]), down: along([0, step])"),
            "{origin}"
        );
    }

    /// #287: the frame of another origin under a point is found through
    /// the same-origin frames over it, with the point in its own viewport
    /// (past its border and padding); a point in this document, or on the
    /// frame's border or padding, finds none.
    #[test]
    fn frame_at_goes_down_to_a_frame_of_another_origin() {
        let found = frame_at((100.0, 50.0));
        assert!(
            found.contains("let doc = document, x = 100, y = 50;"),
            "{found}"
        );
        assert!(
            found.contains("const el = deepestAt(doc, x, y);"),
            "{found}"
        );
        assert!(found.contains("inner[0] >= width || inner[1] >= height) return null;"));
        assert!(found.contains("if (!content) return [el.contentWindow, inner[0], inner[1]];"));
        assert!(found.contains("doc = content; [x, y] = inner;"), "{found}");
    }

    /// #291: a frame of another origin in an open shadow root is found
    /// (the document's hit test names its host), and the point in a frame
    /// under a CSS transform is the one the browser maps it to: from the
    /// `offsetX`/`offsetY` of events of the server's own type, which no
    /// page listens for (a scaled frame got the click at the point in the
    /// top viewport), made in the frame element's own window (Firefox
    /// gives `0, 0` for one made in the window above it).
    #[test]
    fn frame_at_goes_through_shadow_roots_and_transforms() {
        let found = frame_at((100.0, 50.0));
        assert!(
            found.contains(
                "const deepestAt = (root, x, y) => { let el = native(root, 'elementFromPoint')(x, y); while (el && el.shadowRoot) { const inner = el.shadowRoot.elementFromPoint(x, y);"
            ),
            "{found}"
        );
        assert!(found.contains("const win = viewOf(frame),"), "{found}");
        assert!(
            found.contains("new win.MouseEvent(type, { clientX: x, clientY: y })"),
            "{found}"
        );
        assert!(
            found.contains(
                "at = [e.offsetX / zoom, e.offsetY / zoom]; e.stopImmediatePropagation();"
            ),
            "{found}"
        );
        assert!(
            found.contains("frameMap(el).into([x, y]).map(at => Math.floor(at + 0.01))"),
            "{found}"
        );
    }

    /// ISSUE-35: before an element is focused for typing, each iframe it
    /// is in is focused in its parent, so the top document's focus leads
    /// to it (Firefox sends keys to the top document's focused element).
    #[test]
    fn typing_focuses_the_frames_first() {
        for expression in [
            focus("#fr >>> #q"),
            prepare_fill("#fr >>> #q", "x", FillMode::Replace),
        ] {
            assert!(
                expression.contains("w.frameElement.focus()"),
                "{expression}"
            );
        }
    }

    /// #165: when the focus does not land, the focus and fill snippets tell
    /// a frame whose Permissions-Policy denies
    /// `focus-without-user-activation` (Chrome 158+) from a hidden or inert
    /// element, guarded by `features()` (older Chrome does not know the
    /// name, and its `allowsFeature` answers false); a failed focus of a
    /// fill is marked, so the tool can hand the frame the focus. #170: an
    /// element that got the focus and gave it away, or whose frame holds
    /// the focus, refused it itself: the policy is not blamed.
    #[test]
    fn blocked_focus_is_told_from_an_unfocusable_element() {
        let guard = "p.features().includes('focus-without-user-activation') && p.allowsFeature('focus-without-user-activation') === false";
        for expression in [focus("#q"), prepare_fill("#q", "x", FillMode::Replace)] {
            assert!(expression.contains(guard), "{expression}");
            assert!(
                expression.contains(
                    "const p = native(doc, 'featurePolicy'); return !got && !native(doc, 'hasFocus')() && !!p && "
                ),
                "{expression}"
            );
            let focuses = "else if (!own || !el.contains(active)) el.focus(); el.removeEventListener('focus', seen, true); return got;";
            assert!(expression.contains(focuses), "{expression}");
            assert!(
                expression.contains("const got = focusInto(el);"),
                "{expression}"
            );
            assert!(expression.contains("'focus_blocked'"), "{expression}");
        }
        assert!(
            focus("#q").contains(
                ": focusBlocked(el.ownerDocument, got) ? 'focus_blocked' : 'unfocusable'"
            )
        );
        let fill = prepare_fill("#q", "x", FillMode::Replace);
        assert!(
            fill.contains("{ status: 'not_editable', reason: 'it cannot take focus (hidden or inert)', unfocused: true }"),
            "{fill}"
        );
    }

    /// #443: a custom element may be focused by its class alone, whose
    /// `focus()` the snippets do not see on Chrome: they ask for it once, and
    /// leave the focus where it put it. On Firefox they call it.
    #[test]
    fn a_custom_element_is_focused_by_its_class() {
        for expression in [focus("#q"), prepare_fill("#q", "x", FillMode::Replace)] {
            let asks = format!("if (asksFocus(el)) return {{ status: '{OWN_FOCUS}' }};");
            assert!(expression.contains(&asks), "{expression}");
            // The frames are focused before the page is asked, and not after
            let left = format!("{TO_FOCUS} = el; return true;");
            let order = [
                "if (typeof focusedByPage !== 'undefined') return false;",
                "w.frameElement.focus();",
                "if (!el.localName.includes('-') || el.wrappedJSObject) return false;",
                &left,
                "if (own && el.wrappedJSObject) { try { el.wrappedJSObject.focus(); }",
            ];
            let places = order.map(|part| expression.find(part).expect(part));
            assert!(places.is_sorted(), "{expression}");
            // What says that the page did is of the snippet that goes on alone
            assert!(!expression.contains("focusedByPage =>"), "{expression}");
            let on = format!("(focusedByPage => {expression})(true)");
            assert_eq!(once_focused(&expression), on);
        }
    }

    /// #170: the fill check says when the focus went to nothing while
    /// typing (the `<body>`), not when it went to another field.
    #[test]
    fn fill_result_tells_a_lost_focus() {
        let check = fill_result("#b", "nope", FillMode::Replace);
        assert!(
            check.contains(
                "const active = native(doc, 'activeElement'), lost = others === 0 && (!active || active === native(doc, 'body'));"
            ),
            "{check}"
        );
        assert!(check.contains("append, lost, others }"), "{check}");
    }

    /// #177: the preparation watches the `input` events of other fields
    /// (a code split over several boxes moves the focus on), and the check
    /// counts them and does not call the focus lost when one took text.
    #[test]
    fn fill_counts_the_text_typed_into_other_fields() {
        let prepare = prepare_fill("#d1", "1234", FillMode::Replace);
        assert!(
            prepare.contains("if (t !== el && !el.contains(t)) watch.fields.add(t);"),
            "{prepare}"
        );
        assert!(
            prepare.contains("native(doc, 'addEventListener')('input', watch, true);"),
            "{prepare}"
        );
        assert!(prepare.contains(FILL_ELSEWHERE), "{prepare}");
        let check = fill_result("#d1", "1234", FillMode::Replace);
        assert!(
            check.contains("native(doc, 'removeEventListener')('input', watched.watch, true);"),
            "{check}"
        );
        assert!(
            check.contains("lost = others === 0 && (!active || active === native(doc, 'body'));"),
            "{check}"
        );
    }

    /// ISSUE-81: an editable element whose lines are blocks (Enter makes a
    /// `<div>`: its text content "ab" for "a\nb" typed) matches by its
    /// rendered lines too; it was reported as reformatted.
    #[test]
    fn editable_lines_match_the_text() {
        let check = fill_result("#ce", "a\nb", FillMode::Replace);
        let matching = "const matches = value === expected || lines === expected;";
        assert!(check.contains(matching), "{check}");
    }

    /// ISSUE-81: the preparation says whether the field takes several
    /// lines (a textarea or contenteditable), where a newline is Enter.
    #[test]
    fn multiline_fields_are_said() {
        let prepare = prepare_fill("#t", "a", FillMode::Replace);
        assert!(
            prepare.contains("multiline: !(el instanceof W.HTMLInputElement)"),
            "{prepare}"
        );
    }

    /// ISSUE-34: a contenteditable element also gets the keys after the
    /// range (an editor may put its own selection back, as CodeMirror 6
    /// does on Firefox); a form field gets none.
    #[test]
    fn contenteditable_elements_get_the_keys_too() {
        let prepare = prepare_fill("#rich", "x", FillMode::Replace);
        assert!(
            prepare.contains("return { status: 'ready', prefix, keys: field ? [] : keys, multiline: !(el instanceof W.HTMLInputElement) };"),
            "{prepare}"
        );
    }

    /// ISSUE-28: an editor that is neither a field nor contenteditable but
    /// has an EditContext (Monaco) or a focusable text role is focused and
    /// gets the keys that select its content (or move to its end) before
    /// the text is typed; its content cannot be read back, so the result
    /// says it was not checked.
    #[test]
    fn custom_editors_get_keys_and_no_check() {
        let prepare = prepare_fill("e12", "x", FillMode::Replace);
        assert!(prepare.contains("e.editContext"), "{prepare}");
        // An editor without a visible box gets a click on its container first
        assert!(prepare.contains("click: host"), "{prepare}");
        assert!(prepare.contains("return !sized;"), "{prepare}");
        assert!(
            prepare.contains("if (!field && !el.isContentEditable && !custom)"),
            "{prepare}"
        );
        assert!(
            prepare.contains(
                "const keys = append ? [{ key: mac ? 'ArrowDown' : 'End', modifiers: [mod] }]"
            ),
            "{prepare}"
        );
        assert!(
            prepare.contains("return { status: 'ready', prefix: '', click: host, keys };"),
            "{prepare}"
        );
        let result = fill_result("e12", "x", FillMode::Replace);
        assert!(
            result.contains("if (custom) return { status: 'done', unchecked: true, append };"),
            "{result}"
        );
    }

    /// ISSUE-32: in append mode nothing is cleared: the caret goes to the
    /// end of the field (or of the last text of a contenteditable element)
    /// and the result expects the old content followed by the text.
    #[test]
    fn append_types_after_the_content() {
        let prepare = prepare_fill("#q", "x", FillMode::Append);
        assert!(prepare.contains("const append = true;"), "{prepare}");
        assert!(
            prepare.contains("el.setSelectionRange(el.value.length, el.value.length)"),
            "{prepare}"
        );
        assert!(
            prepare.contains("native(doc, 'createTreeWalker')(el, 4)"),
            "{prepare}"
        );
        // A field without a caret (number, email, date) is retyped whole
        assert!(
            prepare.contains("catch (e) { kept = false; prefix = el.value; }"),
            "{prepare}"
        );
        let replace = prepare_fill("#q", "x", FillMode::Replace);
        assert!(replace.contains("const append = false;"), "{replace}");
        let result = fill_result("#q", "x", FillMode::Append);
        assert!(
            result.contains("const expected = append ? (before || '') + text : text;"),
            "{result}"
        );
        assert_eq!(embedded_text(&prepare), "x");
    }

    /// ISSUE-23: a contenteditable element is not emptied through its DOM
    /// (rich text editors keep their own model of it): its contents are
    /// selected so the first typed key replaces them, and an empty text
    /// deletes them through the editing commands; the result is read
    /// without the editors' zero-width placeholders.
    #[test]
    fn rich_text_editors_keep_their_model() {
        let prepare = prepare_fill("#rich", "x", FillMode::Replace);
        assert!(!prepare.contains("el.textContent = ''"), "{prepare}");
        assert!(
            prepare.contains("range.selectNodeContents(el)"),
            "{prepare}"
        );
        assert!(
            prepare.contains("native(doc, 'execCommand')('delete')"),
            "{prepare}"
        );
        let result = fill_result("#rich", "x", FillMode::Replace);
        assert!(result.contains("\\uFEFF"), "{result}");
    }

    #[test]
    fn fill_input_replaces_value() {
        let text = r#"x"; window.__pwned = 1; ""#;
        let expression = prepare_fill("#q", text, FillMode::Replace);
        assert!(expression.contains("el.focus()"));
        assert!(
            expression.contains("value.set.call(el, '')"),
            "{expression}"
        );
        assert!(
            expression.contains("native(el.getRootNode(), 'activeElement')"),
            "{expression}"
        );
        assert_eq!(embedded_text(&expression), text);
        assert_eq!(
            embedded_text(&fill_result("#q", text, FillMode::Replace)),
            text
        );
    }
}
