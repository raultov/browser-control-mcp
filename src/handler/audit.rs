//! `audit_page`: accessibility, SEO and best-practice checks of the
//! rendered page, the same JavaScript on every browser (one snippet in the
//! page, no Lighthouse bundle), plus the console errors the server logged
//! for the tab. Each failing check lists its first elements with the refs
//! `snapshot` gives, so the agent can act on them at once.

use crate::handler::McpHandler;
use crate::handler::cdp_domains::log::LogState;
use crate::handler::frames::TabRefs;
use crate::util::js::NATIVE;
use crate::util::outline::{ELEMENT_LOCATORS, element_helpers};
use rust_mcp_sdk::{
    macros,
    schema::{CallToolError, CallToolRequestParams, CallToolResult},
};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::Mutex;

#[macros::mcp_tool(
    name = "audit_page",
    description = "Audits the page as it is now for accessibility, SEO and best-practice problems, the same on Chrome and Firefox: images without alt; fields, buttons and links without a name; html lang; heading order; duplicate ids; broken aria references; positive tabindex; targets under 24x24 px; contrast under WCAG AA; title, meta description, viewport, vague link text, uncrawlable links, canonical, noindex; doctype, HTTPS, mixed content, distorted images, console errors. Returns each failing check with its first 10 elements (ref, selector, snippet, detail), then the ids that passed or did not apply. For 0-100 scores of a fresh load use lighthouse_report. Approximate: text over images, iframes and closed shadow roots are not checked.",
    read_only_hint = true
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct AuditPageTool {
    /// Default: 'default'.
    pub instance_id: Option<String>,
    /// Default: the active tab.
    pub tab_id: Option<String>,
    /// Categories to check. Default: all three.
    pub categories: Option<Vec<AuditCategory>>,
}

/// A category of checks.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema,
)]
pub enum AuditCategory {
    /// Names, language, headings, ids, focus order, target size, contrast.
    #[serde(rename = "accessibility")]
    Accessibility,
    /// Title, description, viewport, links, canonical, indexing.
    #[serde(rename = "seo")]
    Seo,
    /// Doctype, HTTPS, mixed content, image aspect ratio, console errors.
    #[serde(rename = "best_practices")]
    BestPractices,
}

impl AuditCategory {
    /// Its name in the snippet and the reply.
    fn name(self) -> &'static str {
        match self {
            Self::Accessibility => "accessibility",
            Self::Seo => "seo",
            Self::BestPractices => "best_practices",
        }
    }
}

/// Every category, in the order of the reply.
const ALL: [AuditCategory; 3] = [
    AuditCategory::Accessibility,
    AuditCategory::Seo,
    AuditCategory::BestPractices,
];

/// Most elements a failing check lists (the count gives the rest).
const MAX_ELEMENTS: usize = 10;

/// Most console errors the `errors-in-console` check lists.
const MAX_ERRORS: usize = 10;

/// Every check, `(category, id)`, in the order of the snippet (then the
/// console's): `lighthouse_report` weighs each one (its tests check it).
#[cfg(test)]
pub(crate) const CHECK_IDS: [(&str, &str); 23] = [
    ("accessibility", "image-alt"),
    ("accessibility", "label"),
    ("accessibility", "button-name"),
    ("accessibility", "link-name"),
    ("accessibility", "html-lang"),
    ("accessibility", "heading-order"),
    ("accessibility", "duplicate-id"),
    ("accessibility", "aria-references"),
    ("accessibility", "tabindex"),
    ("accessibility", "target-size"),
    ("accessibility", "color-contrast"),
    ("seo", "document-title"),
    ("seo", "meta-description"),
    ("seo", "viewport"),
    ("seo", "link-text"),
    ("seo", "crawlable-anchors"),
    ("seo", "canonical"),
    ("seo", "is-crawlable"),
    ("best_practices", "doctype"),
    ("best_practices", "is-on-https"),
    ("best_practices", "mixed-content"),
    ("best_practices", "image-aspect-ratio"),
    ("best_practices", "errors-in-console"),
];

/// Declares `audit(wanted, maxElements)`: `{url, audits: [{category, id,
/// title, checked, count, elements: [{ref?, selector?, snippet?,
/// detail?}]}], notes, refs}` for the categories in `wanted` (`refs`: the
/// highest ref number given, see `handler::frames::TabRefs`). `checked` is how
/// many things a check looked at (0: it did not apply), `count` how many
/// failed. It walks the document and its open shadow roots (at most 20 000
/// elements) and needs [`NATIVE`], [`element_helpers`] and
/// [`ELEMENT_LOCATORS`] declared before it.
const AUDIT: &str = r#"const audit = (wanted, maxElements) => {
    const doc = document, notes = [], audits = [], elements = [], MAX = 20000;
    const collect = root => {
        const walker = native(doc, 'createTreeWalker')(root, NodeFilter.SHOW_ELEMENT);
        for (let node = walker.nextNode(); node; node = walker.nextNode()) {
            if (elements.length >= MAX) return;
            elements.push(node);
            if (node.shadowRoot) collect(node.shadowRoot);
        }
    };
    collect(doc);
    if (elements.length >= MAX) notes.push('the page has over ' + MAX + ' elements: only the first ' + MAX + ' were checked');
    if (elements.some(el => tagOf(el) === 'IFRAME' || tagOf(el) === 'FRAME')) notes.push('the content of iframes is not audited');
    const matches = (el, selector) => { try { return el.matches(selector); } catch (e) { return false; } };
    const roleAttr = el => (el.getAttribute('role') || '').trim().split(/\s+/)[0];
    const shown = el => el.checkVisibility ? el.checkVisibility({ visibilityProperty: true }) : el.getClientRects().length > 0;
    // Up the flat tree (`flatParent`, `util::js::COMPOSED`), as assistive
    // technology and inert see the page.
    const within = (el, selector) => { for (let node = el; node; node = flatParent(node)) if (matches(node, selector)) return true; return false; };
    const exposed = el => shown(el) && !within(el, '[aria-hidden="true"], [inert]');
    const add = (category, id, title, failed, checked) => audits.push({ category, id, title, checked, count: failed.length,
        elements: failed.slice(0, maxElements).map(({ el, detail }) => Object.assign(
            el ? { ref: refOf(el), selector: selectorOf(el), snippet: snippetOf(el) } : {}, detail ? { detail } : {})) });
    const contentName = el => nameOf(el, 'button');
    const isRole = (el, roles) => roles.includes(roleAttr(el));
    if (wanted.includes('accessibility')) {
        const svgTitle = el => el.tagName.toLowerCase() === 'svg' && el.querySelector('title') ? clean(el.querySelector('title').textContent) : '';
        const images = elements.filter(el => (tagOf(el) === 'IMG' || matches(el, 'input[type=image]') || roleAttr(el) === 'img')
            && !isRole(el, ['presentation', 'none']) && exposed(el));
        const imageNamed = el => (tagOf(el) === 'IMG' && el.hasAttribute('alt')) || !!(nameOf(el, 'img') || clean(el.getAttribute('title')) || svgTitle(el));
        add('accessibility', 'image-alt', 'Images without alternative text: add alt (alt="" marks a decorative image)',
            images.filter(el => !imageNamed(el)).map(el => ({ el })), images.length);
        const FIELD = 'input:not([type=hidden]):not([type=button]):not([type=submit]):not([type=reset]):not([type=image]), select, textarea, [role=textbox], [role=searchbox], [role=combobox]';
        const fields = elements.filter(el => matches(el, FIELD) && exposed(el));
        add('accessibility', 'label', 'Form fields without an accessible name: give them a <label>, aria-label or aria-labelledby',
            fields.filter(el => !nameOf(el, 'textbox')).map(el => ({ el })), fields.length);
        const buttons = elements.filter(el => (matches(el, 'button, input[type=button], input[type=submit], input[type=reset]') || roleAttr(el) === 'button') && exposed(el));
        add('accessibility', 'button-name', 'Buttons without an accessible name: give them text or aria-label',
            buttons.filter(el => !contentName(el)).map(el => ({ el })), buttons.length);
        const links = elements.filter(el => (matches(el, 'a[href]') || roleAttr(el) === 'link') && exposed(el));
        add('accessibility', 'link-name', 'Links without an accessible name: give them text or aria-label',
            links.filter(el => !contentName(el)).map(el => ({ el })), links.length);
        const html = native(doc, 'documentElement'), lang = html.getAttribute('lang');
        let validLang = false; try { validLang = !!lang && !!lang.trim() && Intl.getCanonicalLocales(lang.trim()).length > 0; } catch (e) {}
        add('accessibility', 'html-lang', 'The page does not declare a valid language: add <html lang="...">',
            validLang ? [] : [{ el: html, detail: lang === null ? 'no lang attribute' : 'lang ' + JSON.stringify(lang) + ' is not a language tag' }], 1);
        const headings = elements.filter(el => (/^H[1-6]$/.test(tagOf(el)) && !roleAttr(el) || roleAttr(el) === 'heading') && exposed(el));
        const skipped = []; let previous = 0;
        for (const h of headings) {
            const level = Number(h.getAttribute('aria-level')) || (/^H[1-6]$/.test(tagOf(h)) ? headingLevel(h) : 2);
            if (previous && level > previous + 1) skipped.push({ el: h, detail: 'level ' + level + ' after level ' + previous });
            previous = level;
        }
        add('accessibility', 'heading-order', 'Headings skip levels: go down one level at a time', skipped, headings.length);
        const byRoot = new Map();
        const idOf = el => el.getAttribute('id');
        for (const el of elements) if (idOf(el)) {
            const root = el.getRootNode(); if (!byRoot.has(root)) byRoot.set(root, new Map());
            const ids = byRoot.get(root); ids.set(idOf(el), (ids.get(idOf(el)) || []).concat(el));
        }
        const duplicated = [];
        for (const ids of byRoot.values()) for (const [id, all] of ids) if (all.length > 1) duplicated.push({ el: all[1], detail: 'id ' + JSON.stringify(id) + ' is used ' + all.length + ' times' });
        add('accessibility', 'duplicate-id', 'Ids used more than once: labels and aria references may point at the wrong element',
            duplicated, elements.filter(idOf).length);
        const REFERENCES = ['aria-labelledby', 'aria-describedby'];
        const referring = elements.filter(el => REFERENCES.some(a => el.hasAttribute(a)));
        const broken = [];
        for (const el of referring) for (const attribute of REFERENCES) {
            const byId = native(el.getRootNode(), 'getElementById');
            const missing = (el.getAttribute(attribute) || '').split(/\s+/).filter(id => id && byId && !byId(id));
            if (missing.length) broken.push({ el, detail: attribute + ' names missing id ' + missing.map(id => JSON.stringify(id)).join(', ') });
        }
        add('accessibility', 'aria-references', 'aria-labelledby or aria-describedby name ids that do not exist', broken, referring.length);
        const ordered = elements.filter(el => el.hasAttribute('tabindex'));
        add('accessibility', 'tabindex', 'tabindex above 0 changes the focus order: use 0 or -1',
            ordered.filter(el => Number(el.getAttribute('tabindex')) > 0).map(el => ({ el, detail: 'tabindex ' + el.getAttribute('tabindex') })), ordered.length);
        const TARGET = 'a[href], button, input:not([type=hidden]), select, textarea, summary, [role=button], [role=link], [role=checkbox], [role=radio], [role=tab], [role=menuitem], [onclick]';
        // Each box is compared with every other: read once, as each read of a
        // DOMRect costs in the world the snippets have in Firefox.
        const boxOf = el => { const { left, top, right, bottom, width, height } = el.getBoundingClientRect(); return { left, top, right, bottom, width, height }; };
        const targets = elements.filter(el => matches(el, TARGET) && !matches(el, ':disabled') && exposed(el))
            .map(el => ({ el, rect: boxOf(el) })).filter(t => t.rect.width > 0 && t.rect.height > 0).slice(0, 2000);
        const inSentence = el => {
            if (tagOf(el) !== 'A' || getComputedStyle(el).display !== 'inline') return false;
            let block = el.parentElement;
            while (block && getComputedStyle(block).display.startsWith('inline')) block = block.parentElement;
            return !!block && clean(block.textContent).length > clean(el.textContent).length;
        };
        const labelled = el => tagOf(el) === 'INPUT' && ['checkbox', 'radio'].includes(el.type) && labelsOf(el).length > 0;
        const small = t => t.rect.width < 24 || t.rect.height < 24;
        const center = r => [r.left + r.width / 2, r.top + r.height / 2];
        const distance = ([x, y], r) => Math.hypot(Math.max(r.left - x, 0, x - r.right), Math.max(r.top - y, 0, y - r.bottom));
        const crowded = t => {
            const c = center(t.rect);
            return targets.some(o => o !== t
                && (distance(c, o.rect) < 12 || (small(o) && Math.hypot(c[0] - center(o.rect)[0], c[1] - center(o.rect)[1]) < 24))
                && !o.el.contains(t.el) && !t.el.contains(o.el));
        };
        add('accessibility', 'target-size', 'Targets under 24x24 px too close to another target: make them larger or space them out',
            targets.filter(t => small(t) && !inSentence(t.el) && !labelled(t.el) && crowded(t))
                .map(t => ({ el: t.el, detail: Math.round(t.rect.width) + 'x' + Math.round(t.rect.height) + ' px' })), targets.length);
        const parseColor = text => {
            const m = /^rgba?\(([^)]+)\)$/.exec(text || ''); if (!m) return null;
            const p = m[1].split(/[\s,/]+/).filter(Boolean).map(parseFloat);
            return p.length >= 3 && !p.some(isNaN) ? [p[0], p[1], p[2], p.length > 3 ? p[3] : 1] : null;
        };
        const over = (top, bottom) => {
            const a = top[3] + bottom[3] * (1 - top[3]); if (!a) return [0, 0, 0, 0];
            return [0, 1, 2].map(i => (top[i] * top[3] + bottom[i] * bottom[3] * (1 - top[3])) / a).concat(a);
        };
        const ancestorsOf = el => { const chain = []; for (let node = el; node; node = flatParent(node)) chain.push(node); return chain; };
        const clear = node => { const style = getComputedStyle(node), color = parseColor(style.backgroundColor); return style.backgroundImage === 'none' && !!color && color[3] === 0; };
        // What is at a point, top first, through open shadow roots: the
        // document's hit test names a shadow host for what its shadow tree
        // paints there (#290), and the shadow root's names those elements,
        // put above their host. Browsers differ in what else a shadow root's
        // lists (Chrome: the whole stack, Firefox: its own elements only).
        const stackAt = (x, y) => {
            const deep = stack => stack.flatMap(node => {
                const shadow = node.shadowRoot;
                if (!shadow || !shadow.elementsFromPoint) return [node];
                return deep(shadow.elementsFromPoint(x, y).filter(node => node.getRootNode() === shadow)).concat(node);
            });
            return deep(native(doc, 'elementsFromPoint')(x, y));
        };
        // What is painted under the middle of the element's text, top first:
        // the element, then what the browser has beneath it there, an
        // ancestor or not (#244: a layer that is its sibling). Hit testing
        // says so for a point in the viewport, and leaves out what takes no
        // pointer events: else the ancestors.
        const ownTexts = el => shownChildren(el, Array.from(el.childNodes)).filter(n => n.nodeType === 3 && n.data.trim());
        const under = el => {
            const chain = ancestorsOf(el), top = native(doc, 'documentElement'), body = native(doc, 'body');
            if (chain.some(node => getComputedStyle(node).pointerEvents === 'none')) return chain;
            const text = ownTexts(el)[0];
            const range = native(doc, 'createRange')(); range.selectNodeContents(text);
            const rect = Array.from(range.getClientRects()).find(r => r.width > 0 && r.height > 0);
            const stack = rect ? stackAt(rect.left + rect.width / 2, rect.top + rect.height / 2) : [], at = stack.indexOf(el);
            if (at < 0) return chain;
            const below = stack.slice(at).filter(node => node !== top);
            // The body's background is the page's when the root has none, also past the body's box.
            if (body && !below.includes(body) && clear(top)) below.push(body);
            return below.concat(top);
        };
        // The groups that fade what a node paints, outermost first: itself
        // and its ancestors with an opacity under 1 (#445), up to one the
        // browser shows above the page, which its ancestors do not fade.
        const onTop = node => matches(node, ':modal') || matches(node, ':popover-open');
        const fading = new Map();
        const groupsOf = node => {
            const path = []; let at = node;
            for (; at && !fading.has(at); at = flatParent(at)) path.push(at);
            let groups = at ? fading.get(at) : [];
            for (const next of path.reverse()) {
                const opacity = Number(getComputedStyle(next).opacity);
                if (onTop(next)) groups = [];
                if (opacity < 1) groups = groups.concat({ opacity });
                fading.set(next, groups);
            }
            return groups;
        };
        const shownThrough = groups => groups.reduce((alpha, group) => alpha * group.opacity, 1);
        // The colour that layers paint, bottom first, a colour and its groups
        // each: a group is painted apart, then faded as one over what is below.
        const painted = (layers, depth = 0) => {
            let below = [0, 0, 0, 0];
            for (let i = 0, end; i < layers.length; i = end) {
                const [color, groups] = layers[i], group = groups[depth]; end = i + 1;
                if (!group) { below = over(color, below); continue; }
                while (end < layers.length && layers[end][1][depth] === group) end++;
                const [r, g, b, a] = painted(layers.slice(i, end), depth + 1);
                below = over([r, g, b, a * group.opacity], below);
            }
            return below;
        };
        const PICTURES = new Set(['IMG', 'VIDEO', 'CANVAS', 'SVG', 'IFRAME', 'OBJECT', 'EMBED']);
        // The layers under the element's text, or null when one is not a colour.
        const layersUnder = el => {
            const layers = [], top = native(doc, 'documentElement'), body = native(doc, 'body');
            for (const node of under(el)) {
                // The page's canvas, when the root has no background, is the body's: no opacity of the body fades it.
                const groups = node === body && clear(top) ? [] : groupsOf(node), alpha = shownThrough(groups);
                if (!alpha) continue;
                if (node !== el && !node.contains(el) && PICTURES.has(node.tagName.toUpperCase())) return null;
                const style = getComputedStyle(node);
                if (style.backgroundImage !== 'none') return null;
                const color = parseColor(style.backgroundColor); if (!color) return null;
                if (color[3] > 0) { layers.push([color, groups]); if (color[3] * alpha >= 1) break; }
            }
            return [[[255, 255, 255, 1], []]].concat(layers.reverse());
        };
        const luminance = c => { const [r, g, b] = c.slice(0, 3).map(v => { v /= 255; return v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4); }); return 0.2126 * r + 0.7152 * g + 0.0722 * b; };
        const hex = c => '#' + c.slice(0, 3).map(v => Math.round(v).toString(16).padStart(2, '0')).join('');
        const NO_TEXT = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE', 'TITLE', 'OPTION', 'HEAD']);
        const texts = elements.filter(el => !NO_TEXT.has(tagOf(el)) && ownTexts(el).length
            && !matches(el, ':disabled') && !within(el, '[aria-disabled="true"]') && exposed(el)).slice(0, 3000);
        let unknown = 0; const faint = [];
        for (const el of texts) {
            const style = getComputedStyle(el), color = parseColor(style.color), size = parseFloat(style.fontSize);
            const groups = groupsOf(el);
            if (!size || (color && color[3] === 0) || !shownThrough(groups)) continue;
            const layers = color && layersUnder(el);
            if (!layers) { unknown++; continue; }
            const background = painted(layers), fg = painted(layers.concat([[color, groups]])), [l1, l2] = [luminance(fg), luminance(background)].sort((a, b) => b - a);
            const ratio = (l1 + 0.05) / (l2 + 0.05), bold = Number(style.fontWeight) >= 700;
            const needed = size >= 24 || (bold && size >= 18.66) ? 3 : 4.5;
            if (ratio < needed) faint.push({ el, detail: 'contrast ' + ratio.toFixed(2) + ':1, needs ' + needed + ':1 (' + hex(fg) + ' on ' + hex(background) + ', ' + Math.round(size) + ' px)' });
        }
        if (unknown) notes.push(unknown + ' text element(s) over an image, a background image or gradient, or in a colour format not read, were not checked for contrast');
        add('accessibility', 'color-contrast', 'Text with too little contrast against its background (WCAG AA)', faint, texts.length - unknown);
    }
    if (wanted.includes('seo')) {
        const title = clean(native(doc, 'title')), first = native(doc, 'querySelector'), all = selector => Array.from(native(doc, 'querySelectorAll')(selector));
        add('seo', 'document-title', 'The page has no <title>', title ? [] : [{ el: first('title'), detail: 'empty or missing title' }], 1);
        const description = first('meta[name="description" i]');
        add('seo', 'meta-description', 'The page has no meta description',
            description && clean(description.getAttribute('content')) ? [] : [{ el: description, detail: description ? 'empty content' : 'no <meta name="description">' }], 1);
        const viewport = first('meta[name="viewport" i]'), content = viewport ? viewport.getAttribute('content') || '' : '';
        add('seo', 'viewport', 'The page has no viewport meta tag with a width or initial-scale',
            /width|initial-scale/i.test(content) ? [] : [{ el: viewport, detail: viewport ? 'content ' + JSON.stringify(content) : 'no <meta name="viewport">' }], 1);
        const VAGUE = new Set(['click here', 'click this', 'go', 'here', 'information', 'learn more', 'more', 'more info', 'more information',
            'right here', 'read more', 'see more', 'start', 'this', 'link']);
        const anchors = elements.filter(el => matches(el, 'a[href]') && exposed(el));
        add('seo', 'link-text', 'Links with text that does not say where they go',
            anchors.filter(el => !el.hasAttribute('aria-label') && VAGUE.has(textOf(el).toLowerCase().replace(/[.!?:…»›>]+$/, '').trim()))
                .map(el => ({ el, detail: JSON.stringify(textOf(el)) })), anchors.length);
        const allAnchors = elements.filter(el => tagOf(el) === 'A');
        add('seo', 'crawlable-anchors', 'Links a crawler cannot follow: give them a real href',
            allAnchors.filter(el => /^\s*javascript:/i.test(el.getAttribute('href') || '') || (!el.hasAttribute('href') && (el.hasAttribute('onclick') || roleAttr(el) === 'link')))
                .map(el => ({ el, detail: el.hasAttribute('href') ? 'javascript: href' : 'no href' })), allAnchors.length);
        const canonicals = all('link[rel~="canonical" i]'), wrong = [];
        if (canonicals.length > 1) wrong.push({ el: canonicals[1], detail: canonicals.length + ' canonical links' });
        for (const link of canonicals.slice(0, 1)) {
            let url = null; try { url = new URL(link.getAttribute('href') || '', location.href); } catch (e) {}
            if (!url || !link.getAttribute('href')) wrong.push({ el: link, detail: 'not a valid URL' });
            else if (location.protocol === 'https:' && url.protocol === 'http:') wrong.push({ el: link, detail: 'points to http: from an https: page' });
        }
        add('seo', 'canonical', 'The canonical link is not valid', wrong, canonicals.length);
        const robots = all('meta[name="robots" i], meta[name="googlebot" i]');
        add('seo', 'is-crawlable', 'A robots meta tag keeps the page out of search results',
            robots.filter(m => (m.getAttribute('content') || '').split(',').some(rule => ['noindex', 'none'].includes(rule.trim().toLowerCase()))).map(el => ({ el, detail: 'content ' + JSON.stringify(el.getAttribute('content')) })), 1);
    }
    if (wanted.includes('best_practices')) {
        const doctype = native(doc, 'doctype'), quirks = native(doc, 'compatMode') !== 'CSS1Compat';
        const doctypeIssue = !doctype ? 'no <!DOCTYPE html>' : doctype.name.toLowerCase() !== 'html' ? 'doctype ' + doctype.name : quirks ? 'the page renders in quirks mode' : null;
        add('best_practices', 'doctype', 'The page lacks <!DOCTYPE html> and renders in quirks mode', doctypeIssue ? [{ detail: doctypeIssue }] : [], 1);
        const local = ['localhost', '127.0.0.1', '[::1]'].includes(location.hostname);
        add('best_practices', 'is-on-https', 'The page is served over http:',
            location.protocol === 'http:' && !local ? [{ detail: location.origin }] : [], 1);
        const mixed = [];
        if (location.protocol === 'https:') {
            const SOURCES = 'img[src], script[src], iframe[src], audio[src], video[src], source[src], embed[src], object[data], link[rel~="stylesheet" i][href], link[rel~="icon" i][href]';
            const seen = new Set();
            for (const el of elements.filter(el => matches(el, SOURCES))) {
                const url = el.src || el.data || el.href || '';
                if (/^http:/i.test(url)) { seen.add(url); mixed.push({ el, detail: cut(url, 150) }); }
            }
            for (const entry of performance.getEntriesByType('resource'))
                if (/^http:/i.test(entry.name) && !seen.has(entry.name)) { seen.add(entry.name); mixed.push({ detail: cut(entry.name, 150) }); }
        }
        add('best_practices', 'mixed-content', 'An https: page loads http: resources', mixed, location.protocol === 'https:' ? 1 : 0);
        // The box the picture fills: without its padding and border, and as
        // laid out, whatever a transform turns it to (#398).
        const pictureBox = el => {
            const style = getComputedStyle(el), px = name => parseFloat(style[name]) || 0;
            const around = (a, b) => style.boxSizing === 'border-box'
                ? px('padding' + a) + px('padding' + b) + px('border' + a + 'Width') + px('border' + b + 'Width') : 0;
            return { width: px('width') - around('Left', 'Right'), height: px('height') - around('Top', 'Bottom') };
        };
        const pictures = elements.filter(el => tagOf(el) === 'IMG' && el.complete && el.naturalWidth > 0 && el.naturalHeight > 0 && shown(el)
            && !/\.svg(\?|#|$)|^data:image\/svg/i.test(el.currentSrc || el.src) && ['fill', ''].includes(getComputedStyle(el).objectFit))
            .map(el => ({ el, box: pictureBox(el) })).filter(p => p.box.width > 5 && p.box.height > 5);
        add('best_practices', 'image-aspect-ratio', 'Images shown with a distorted aspect ratio',
            pictures.filter(({ el, box }) => { const natural = el.naturalWidth / el.naturalHeight; return Math.abs(box.width / box.height - natural) / natural > 0.1; })
                .map(({ el, box }) => ({ el, detail: 'shown ' + (box.width / box.height).toFixed(2) + ', natural ' + (el.naturalWidth / el.naturalHeight).toFixed(2) })), pictures.length);
    }
    return { url: location.href, audits, notes, refs: refCount() };
};"#;

impl AuditPageTool {
    /// The categories asked for, in reply order (all by default).
    fn wanted(&self) -> Vec<AuditCategory> {
        match &self.categories {
            Some(asked) if !asked.is_empty() => {
                ALL.into_iter().filter(|c| asked.contains(c)).collect()
            }
            _ => ALL.to_vec(),
        }
    }

    /// The page's checks for the categories asked for, with the refs of
    /// the elements it finds numbered as `refs` says, which keeps the
    /// highest number they got.
    pub(crate) fn snippet(&self, refs: TabRefs<'_>) -> String {
        let wanted: Vec<&str> = self.wanted().into_iter().map(AuditCategory::name).collect();
        let wanted = serde_json::to_string(&wanted).unwrap_or_else(|_| "[]".into());
        let helpers = element_helpers(refs.floor());
        format!(
            "(() => {{ {NATIVE} {helpers} {ELEMENT_LOCATORS} {AUDIT} return audit({wanted}, {MAX_ELEMENTS}); }})()"
        )
    }

    /// The reply from what the page found and the tab's console (shared
    /// by every browser): a line with the totals, then the failing checks
    /// with their elements, the ids of the passed and not applicable ones,
    /// and notes.
    pub(crate) async fn report(&self, found: Value, log: &Arc<Mutex<LogState>>) -> CallToolResult {
        let audits = self.checks(&found, log, None).await;
        let url = found["url"].as_str().unwrap_or_default();
        let notes = found["notes"].clone();
        CallToolResult::text_content(vec![summarize(&self.wanted(), url, audits, notes).into()])
    }

    /// The checks the page ran, then (with best practices) the console's,
    /// counting the errors logged from `since` (ms since the epoch) on, or
    /// all of them.
    pub(crate) async fn checks(
        &self,
        found: &Value,
        log: &Arc<Mutex<LogState>>,
        since: Option<f64>,
    ) -> Vec<Value> {
        let mut audits = found["audits"].as_array().cloned().unwrap_or_default();
        if self.wanted().contains(&AuditCategory::BestPractices) {
            audits.push(console_audit(log, since).await);
        }
        audits
    }

    /// Chrome: runs the checks in the tab's page and reads its console.
    pub async fn handle(
        params: CallToolRequestParams,
        handler: &McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let args: AuditPageTool = crate::handler::parse_args(params)?;
        let session = handler.session(args.instance_id.clone()).await?;
        let target = session.target(args.tab_id.clone()).await?;
        let tab = target.page_tab().map(|tab| tab.target_id().to_string());
        let refs = TabRefs::page(&session.frames, tab.as_deref());
        let found = crate::handler::snippet_value(&target, &args.snippet(refs)).await?;
        refs.saw(&found);
        let log = session.log_state(args.tab_id.clone())?;
        Ok(args.report(found, &log).await)
    }
}

/// The `errors-in-console` check: the errors the tab's current document
/// logged (from `since` on, when given), those a full console left out too.
/// The console keeps the earlier documents' messages, which are not the page's
/// as it is now (#323).
async fn console_audit(log: &Arc<Mutex<LogState>>, since: Option<f64>) -> Value {
    let state = log.lock().await;
    let errors: Vec<Value> = state
        .messages
        .iter()
        .filter(|m| m.is_error())
        .filter(|m| state.of_current_document(m))
        .filter(|m| since.is_none_or(|since| m.timestamp >= since))
        .map(|m| {
            let at = match (&m.url, m.line_number) {
                (Some(url), Some(line)) => format!(" @ {url}:{line}"),
                (Some(url), None) => format!(" @ {url}"),
                _ => String::new(),
            };
            json!({"detail": crate::util::text::capped(&format!("{}{at}", m.text), 200)})
        })
        .collect();
    json!({
        "category": "best_practices",
        "id": "errors-in-console",
        "title": "The page logged errors to the console (get_console_logs shows them whole)",
        "checked": 1,
        "count": errors.len() as u64 + state.errors_left_out(),
        "elements": errors.into_iter().take(MAX_ERRORS).collect::<Vec<_>>(),
    })
}

/// Whether a check found something.
fn failing(audit: &Value) -> bool {
    audit["count"].as_u64().unwrap_or(0) > 0
}

/// Whether a check had something to look at.
fn applies(audit: &Value) -> bool {
    audit["checked"].as_u64().unwrap_or(0) > 0
}

/// The ids of the checks `keep` picks.
fn ids(audits: &[Value], keep: impl Fn(&Value) -> bool) -> Vec<Value> {
    audits
        .iter()
        .filter(|a| keep(a))
        .map(|a| a["id"].clone())
        .collect()
}

/// `{failed, passed, not_applicable}` per category, and `name failed`
/// for the totals line.
fn per_category(
    wanted: &[AuditCategory],
    audits: &[Value],
) -> (serde_json::Map<String, Value>, Vec<String>) {
    let mut summary = serde_json::Map::new();
    let mut totals = Vec::new();
    for category in wanted {
        let own: Vec<&Value> = audits
            .iter()
            .filter(|a| a["category"] == category.name())
            .collect();
        let failed = own.iter().filter(|a| failing(a)).count();
        let passed = own.iter().filter(|a| !failing(a) && applies(a)).count();
        let not_applicable = own.len() - failed - passed;
        totals.push(format!("{} {failed}", category.name()));
        summary.insert(
            category.name().into(),
            json!({"failed": failed, "passed": passed, "not_applicable": not_applicable}),
        );
    }
    (summary, totals)
}

/// The reply's text: the totals line and the JSON body.
fn summarize(wanted: &[AuditCategory], url: &str, audits: Vec<Value>, notes: Value) -> String {
    let (summary, totals) = per_category(wanted, &audits);
    let passed = ids(&audits, |a| !failing(a) && applies(a));
    let not_applicable = ids(&audits, |a| !failing(a) && !applies(a));
    let failed: Vec<Value> = audits
        .into_iter()
        .filter(failing)
        .map(|mut a| {
            if let Some(fields) = a.as_object_mut() {
                fields.remove("checked");
            }
            a
        })
        .collect();
    let first = format!(
        "Audit of {url}: {} failing check(s) ({}). Elements carry snapshot refs for click_element, scroll or capture_screenshot.",
        failed.len(),
        totals.join(", ")
    );
    let mut body = json!({
        "url": url,
        "summary": summary,
        "failed": failed,
        "passed": passed,
        "not_applicable": not_applicable,
    });
    if notes.as_array().is_some_and(|n| !n.is_empty()) {
        body["notes"] = notes;
    }
    format!(
        "{first}\n{}",
        serde_json::to_string_pretty(&body).unwrap_or_default()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::cdp_domains::log::ConsoleMessage;

    /// LH-SCORE-03: `CHECK_IDS` lists the snippet's checks, in order, and
    /// the console's.
    #[test]
    fn check_ids_are_the_snippets() {
        let added: Vec<(String, String)> = AUDIT
            .split("add('")
            .skip(1)
            .filter_map(|rest| {
                let (category, rest) = rest.split_once("', '")?;
                let id = rest.split('\'').next()?;
                Some((category.to_string(), id.to_string()))
            })
            .collect();
        let listed: Vec<(String, String)> = CHECK_IDS[..CHECK_IDS.len() - 1]
            .iter()
            .map(|(c, i)| (c.to_string(), i.to_string()))
            .collect();
        assert_eq!(added, listed);
        assert_eq!(CHECK_IDS[CHECK_IDS.len() - 1].1, "errors-in-console");
    }

    /// ISSUE-104: a checkbox or radio's labels come from the shared map
    /// (`labelsOf`), not `el.labels`, which scans the document per element.
    #[test]
    fn labels_come_from_the_shared_map() {
        assert!(AUDIT.contains("labelsOf(el).length"), "{AUDIT}");
        assert!(!AUDIT.contains("el.labels"), "{AUDIT}");
    }

    /// #244: a text's background is what the browser has under it, a
    /// layer that is not its ancestor too (white text over a sibling's
    /// black was `#fff on #fff`), and text over an image is not checked.
    #[test]
    fn a_text_background_is_what_is_painted_under_it() {
        assert!(
            AUDIT.contains("native(doc, 'elementsFromPoint')(x, y)"),
            "{AUDIT}"
        );
        assert!(AUDIT.contains("for (const node of under(el))"), "{AUDIT}");
        assert!(AUDIT.contains("PICTURES.has("), "{AUDIT}");
        // And the ancestors remain where hit testing cannot say
        assert!(AUDIT.contains("if (at < 0) return chain;"), "{AUDIT}");
    }

    /// #445: a text and its background are compared as they show: what fades
    /// them, an ancestor's `opacity` too, is a layer over what is below it.
    /// Faded whole, the text is not checked.
    #[test]
    fn a_faded_text_is_compared_as_it_shows() {
        for part in [
            "if (opacity < 1) groups = groups.concat({ opacity });",
            "const background = painted(layers), fg = painted(layers.concat([[color, groups]]))",
            "if (!size || (color && color[3] === 0) || !shownThrough(groups)) continue;",
        ] {
            assert!(AUDIT.contains(part), "{part}");
        }
    }

    /// #290: what an open shadow root paints under a text is its
    /// background: the document's hit test names only the shadow host
    /// (slotted white text on the black of the shadow root's wrapper was
    /// `#fff on #fff`), so each host's shadow root is asked for its own
    /// elements there, and text in a shadow root is found in that stack
    /// too instead of reading its ancestors alone.
    #[test]
    fn layers_in_open_shadow_roots_are_under_a_text() {
        assert!(
            AUDIT.contains(
                "shadow.elementsFromPoint(x, y).filter(node => node.getRootNode() === shadow)"
            ),
            "{AUDIT}"
        );
        assert!(AUDIT.contains("const stack = rect ? stackAt("), "{AUDIT}");
        assert!(!AUDIT.contains("el.getRootNode() !== doc"), "{AUDIT}");
    }

    /// #339: `heading-order` reads a native heading's level as snapshot
    /// does (the browser's, which `headingoffset` changes, where it has
    /// `:heading()`), after `aria-level`.
    #[test]
    fn heading_order_reads_the_browsers_levels() {
        assert!(
            AUDIT.contains("Number(h.getAttribute('aria-level')) || (/^H[1-6]$/.test(tagOf(h)) ? headingLevel(h) : 2)"),
            "{AUDIT}"
        );
        assert!(
            element_helpers(0).contains("const headingLevel = el => {"),
            "the audit's snippet declares it"
        );
    }

    /// #286: an element under an aria-hidden, inert or aria-disabled
    /// ancestor is exempt also across a shadow root or a slot: every walk
    /// up goes through the flat tree (`closest` stops at the shadow root,
    /// and an image in the shadow root of a hidden host was listed).
    #[test]
    fn ancestors_are_those_of_the_flat_tree() {
        assert!(
            AUDIT.contains("node = flatParent(node)) if (matches(node, selector)) return true;"),
            "{AUDIT}"
        );
        assert!(
            element_helpers(0).contains(
                "const flatParent = node => node.assignedSlot || node.parentElement || (node.parentNode && native(node.parentNode, 'host')) || null;"
            ),
            "the audit's snippet declares it"
        );
        assert!(
            AUDIT.contains("!within(el, '[aria-hidden=\"true\"], [inert]')"),
            "{AUDIT}"
        );
        assert!(
            AUDIT.contains("!within(el, '[aria-disabled=\"true\"]')"),
            "{AUDIT}"
        );
        assert!(
            AUDIT.contains("node = flatParent(node)) chain.push(node)"),
            "{AUDIT}"
        );
        assert!(!AUDIT.contains(".closest("), "{AUDIT}");
    }

    fn tool(args: Value) -> AuditPageTool {
        serde_json::from_value(args).unwrap()
    }

    fn message(level: &str, text: &str) -> ConsoleMessage {
        ConsoleMessage {
            source: "javascript".into(),
            level: level.into(),
            text: text.into(),
            timestamp: 0.0,
            url: Some("http://a/app.js".into()),
            line_number: Some(3),
            channel: Default::default(),
            document: None,
            uncaught: false,
            commit: 0,
            target_type: None,
        }
    }

    fn log(messages: Vec<ConsoleMessage>) -> Arc<Mutex<LogState>> {
        let mut state = LogState::default();
        state.messages = messages.into();
        Arc::new(Mutex::new(state))
    }

    /// ISSUE-55: the snippet runs the shared element helpers (so its refs
    /// are snapshot's) and the categories asked for, all by default.
    #[test]
    fn snippet_runs_the_categories_asked_for() {
        let tables = crate::handler::frames::FrameTables::default();
        let refs = TabRefs::page(&tables, None);
        let all = tool(json!({})).snippet(refs);
        assert!(
            all.starts_with(&format!(
                "(() => {{ {NATIVE} {} {ELEMENT_LOCATORS} {AUDIT}",
                element_helpers(0)
            )),
            "{all}"
        );
        assert!(
            all.ends_with(r#"return audit(["accessibility","seo","best_practices"], 10); })()"#),
            "{all}"
        );
        let seo = tool(json!({"categories": ["seo", "accessibility"]})).snippet(refs);
        assert!(
            seo.ends_with(r#"return audit(["accessibility","seo"], 10); })()"#),
            "{seo}"
        );
    }

    /// ISSUE-55: the checks follow WCAG AA and Lighthouse's thresholds.
    #[test]
    fn checks_follow_the_published_thresholds() {
        for needle in [
            "const needed = size >= 24 || (bold && size >= 18.66) ? 3 : 4.5;",
            "const small = t => t.rect.width < 24 || t.rect.height < 24;",
            "(distance(c, o.rect) < 12 ||",
            "'click here', 'click this', 'go', 'here'",
            "Math.abs(box.width / box.height - natural) / natural > 0.1",
            "native(doc, 'compatMode') !== 'CSS1Compat'",
            "Intl.getCanonicalLocales(lang.trim())",
        ] {
            assert!(AUDIT.contains(needle), "{needle}");
        }
    }

    /// #398: an image's shown ratio is its content box's: padding, a
    /// border or a rotation does not distort the picture.
    #[test]
    fn a_pictures_ratio_is_its_content_boxs() {
        assert!(AUDIT.contains("box: pictureBox(el)"), "{AUDIT}");
        assert!(
            AUDIT.contains("style.boxSizing === 'border-box'"),
            "{AUDIT}"
        );
    }

    /// #399: a robots meta tag blocks indexing with a rule that is
    /// `noindex` or `none`, not with one that holds the word
    /// (`max-image-preview:none`).
    #[test]
    fn robots_rules_are_compared_whole() {
        assert!(
            AUDIT.contains(
                ".split(',').some(rule => ['noindex', 'none'].includes(rule.trim().toLowerCase()))"
            ),
            "{AUDIT}"
        );
    }

    /// ISSUE-55: links in a line of text are exempt from the target size
    /// (WCAG's inline exception: up to the first block ancestor, as a
    /// citation `<sup><a>[1]</a></sup>`), and a descendant's title names
    /// a link or button (an icon `<div title="upvote">`): #329, a button or
    /// link is named from its content as the accessible-name computation
    /// names it (`contentText`), which takes a descendant's title, CSS
    /// generated text and open shadow roots.
    #[test]
    fn inline_links_and_titled_icons_pass() {
        assert!(
            AUDIT.contains("while (block && getComputedStyle(block).display.startsWith('inline')) block = block.parentElement;"),
            "{AUDIT}"
        );
        assert!(
            AUDIT.contains("const contentName = el => nameOf(el, 'button');"),
            "{AUDIT}"
        );
        let helpers = element_helpers(0);
        assert!(
            helpers.contains("if (FROM_CONTENT.has(role)) { const named = contentText(el);"),
            "the audit's snippet declares it"
        );
        assert!(
            helpers.contains("return clean(text) ? text : node.getAttribute('title') || '';"),
            "{helpers}"
        );
    }

    /// #322: a button whose aria-labelledby names an image is named by the
    /// image's alt, as the browser names it: each element aria-labelledby
    /// names gives its own name (its aria-label, alt, an input button's
    /// value, its text or its descendants'), not only its text, which an
    /// image has none of.
    #[test]
    fn aria_labelledby_names_by_each_targets_own_name() {
        let helpers = element_helpers(0);
        assert!(
            helpers.contains(".filter(Boolean).map(referencedText).join(' ')"),
            "{helpers}"
        );
        assert!(
            helpers.contains(
                "(tagOf(node) === 'INPUT' && node.type === 'image')) return node.getAttribute('alt')"
            ),
            "{helpers}"
        );
        assert!(
            helpers.contains("const children = flatChildren(node, host => host.shadowRoot)"),
            "{helpers}"
        );
    }

    /// #410: ids are read as attributes, as a form's field named `id` takes
    /// the place of the form's property; #408: a text its element hides
    /// (a closed `<details>`) has no contrast to check.
    #[test]
    fn ids_are_attributes_and_hidden_text_has_no_contrast() {
        for needle in [
            "const idOf = el => el.getAttribute('id');",
            "elements.filter(idOf).length",
            "shownChildren(el, Array.from(el.childNodes)).filter(n => n.nodeType === 3",
            "&& ownTexts(el).length",
        ] {
            assert!(AUDIT.contains(needle), "{needle}");
        }
        assert!(!AUDIT.contains("el.id"), "{AUDIT}");
    }

    /// #326: a button whose aria-labelledby names a label hidden by
    /// `visibility: hidden` (rendered, so its `innerText` is empty), or a
    /// text field, is named by the label's text and the field's value, as
    /// the browser names it: the element named is walked as the
    /// accessible-name computation walks it, its hidden content included
    /// when it is hidden itself.
    #[test]
    fn aria_labelledby_takes_a_hidden_targets_text_and_a_fields_value() {
        let helpers = element_helpers(0);
        assert!(
            helpers.contains(
                "const referencedText = el => inHiddenContents(el) ? '' : clean(textAlternative(el, el, unrendered(el)));"
            ),
            "{helpers}"
        );
        assert!(
            helpers.contains("el.checkVisibility({ visibilityProperty: true })"),
            "{helpers}"
        );
        assert!(
            helpers
                .contains("(tagOf(el) === 'INPUT' && TEXT_INPUTS.has(el.type))) return el.value;"),
            "{helpers}"
        );
    }

    /// ISSUE-55: failing checks list their elements (without `checked`),
    /// the others are passed or not applicable, per category; console
    /// errors fail best practices, warnings do not.
    #[tokio::test]
    async fn report_sorts_the_checks() {
        // Given a page with an image without alt, no headings and a title
        let found = json!({"url": "http://a/", "notes": ["the content of iframes is not audited"], "audits": [
            {"category": "accessibility", "id": "image-alt", "title": "Images without alternative text", "checked": 2, "count": 1,
             "elements": [{"ref": "e3", "selector": "img:nth-of-type(2)", "snippet": "<img src=\"a.png\">"}]},
            {"category": "accessibility", "id": "heading-order", "title": "Headings skip levels", "checked": 0, "count": 0, "elements": []},
            {"category": "seo", "id": "document-title", "title": "The page has no <title>", "checked": 1, "count": 0, "elements": []}]});
        // And a console with an error and a warning
        let log = log(vec![
            message("error", "boom"),
            message("warning", "careful"),
        ]);
        // When the report is made
        let reply = tool(json!({})).report(found, &log).await;
        let text = crate::handler::cdp_domains::tests::reply_text(&reply);
        // Then the first line counts the failing checks per category
        let (first, body) = text.split_once('\n').unwrap();
        assert_eq!(
            first,
            "Audit of http://a/: 2 failing check(s) (accessibility 1, seo 0, best_practices 1). Elements carry snapshot refs for click_element, scroll or capture_screenshot."
        );
        let body: Value = serde_json::from_str(body).unwrap();
        assert_eq!(
            body["summary"]["accessibility"],
            json!({"failed": 1, "passed": 0, "not_applicable": 1})
        );
        assert_eq!(body["failed"][0]["elements"][0]["ref"], "e3");
        assert!(body["failed"][0].get("checked").is_none(), "{body}");
        assert_eq!(body["failed"][1]["id"], "errors-in-console");
        assert_eq!(
            body["failed"][1]["elements"],
            json!([{"detail": "boom @ http://a/app.js:3"}])
        );
        assert_eq!(body["passed"], json!(["document-title"]));
        assert_eq!(body["not_applicable"], json!(["heading-order"]));
        assert_eq!(body["notes"][0], "the content of iframes is not audited");
    }

    /// #323: `errors-in-console` counts the errors of the page as it is
    /// now: an earlier page's, which the console keeps, are not.
    #[tokio::test]
    async fn console_counts_the_current_documents_errors() {
        // Given a tab whose page logged an error, then moved to another page that logged one
        let log = log(vec![message("error", "boom-from-err-page")]);
        {
            let mut state = log.lock().await;
            state.on_document_committed("http://a/clean.html", None);
            state.push_message(message("error", "boom-from-clean-page"));
        }
        // When the page is audited
        let found = json!({"url": "http://a/clean.html", "notes": [], "audits": []});
        let reply = tool(json!({"categories": ["best_practices"]}))
            .report(found, &log)
            .await;
        // Then only the current page's error counts
        let text = crate::handler::cdp_domains::tests::reply_text(&reply);
        assert!(text.contains("boom-from-clean-page"), "{text}");
        assert!(!text.contains("boom-from-err-page"), "{text}");
        assert_eq!(log.lock().await.messages.len(), 2);
    }

    /// #468: a page that logs without end fails `errors-in-console` all the
    /// same, and the count has the errors that the full console left out.
    #[tokio::test]
    async fn a_page_that_logs_without_end_keeps_its_errors() {
        // Given a page that logged 2 errors, and then 1200 messages
        let log = log(vec![]);
        let logs = async |level: &str, count: u32| {
            let mut state = log.lock().await;
            (0..count).for_each(|n| state.push_message(message(level, &format!("{level} {n}"))));
        };
        log.lock().await.on_document_committed("http://a/", None);
        logs("error", 2).await;
        logs("log", 1200).await;
        // When it is audited, Then both are counted
        assert_eq!(console_audit(&log, None).await["count"], 2);
        // And given 1100 more errors, Then all of them
        logs("error", 1100).await;
        let audit = console_audit(&log, None).await;
        assert_eq!(audit["count"], 1102);
        assert_eq!(audit["elements"].as_array().unwrap().len(), MAX_ERRORS);
    }

    /// ISSUE-55: without best practices the console is not a check.
    #[tokio::test]
    async fn console_counts_only_for_best_practices() {
        let found = json!({"url": "http://a/", "notes": [], "audits": []});
        let log = log(vec![message("error", "boom")]);
        let reply = tool(json!({"categories": ["seo"]}))
            .report(found, &log)
            .await;
        let text = crate::handler::cdp_domains::tests::reply_text(&reply);
        assert!(
            text.starts_with("Audit of http://a/: 0 failing check(s) (seo 0)."),
            "{text}"
        );
        assert!(
            !text.contains("errors-in-console") && !text.contains("\"notes\""),
            "{text}"
        );
    }

    /// ISSUE-55 (Chrome): the checks run in the tab's page.
    #[tokio::test]
    async fn chrome_runs_the_checks_in_the_page() {
        use crate::handler::cdp_domains::tests::{call, mock_handler, spawn_recording_mock};
        // Given a page whose checks find nothing
        let mock = spawn_recording_mock().await;
        mock.respond_with("Runtime.evaluate", |_| {
            json!({"result": {"result": {"type": "object", "value": {"url": "http://a/", "notes": [], "audits": []}}}})
        });
        let handler = mock_handler(mock.http_port);
        // When the page is audited
        let reply = AuditPageTool::handle(call("audit_page", json!({})), &handler)
            .await
            .unwrap();
        // Then the snippet ran there and only the console check remains
        let text = crate::handler::cdp_domains::tests::reply_text(&reply);
        assert!(
            text.contains("\"passed\": [\n    \"errors-in-console\"\n  ]"),
            "{text}"
        );
        let sent = &mock.commands_named("Runtime.evaluate")[0].params;
        assert!(
            sent["expression"]
                .as_str()
                .unwrap()
                .contains("const audit = (wanted, maxElements)"),
            "{sent}"
        );
    }
}
