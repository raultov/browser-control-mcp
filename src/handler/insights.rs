//! `profile_page_performance`'s `insights`: what explains the numbers,
//! read in the page with the Web Performance APIs, the same JavaScript on
//! every browser (Chrome's trace has no ready-made explanation). Sections a
//! browser does not report are `null`, with a note; a few findings are
//! derived from the web.dev thresholds.

use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::util::js::{COMPOSED, NATIVE};
use rust_mcp_sdk::schema::CallToolError;
use serde_json::{Value, json};

/// The snippet: `{document, lcp, inp, cls, render_blocking, long_frames,
/// long_scripts, slowest_resources, dom_size, images, third_parties,
/// totals, lcp_supported, inp_supported}`, at most 5 entries per list, and in
/// `totals` what the findings say of the whole ones (#396). A long
/// frame's parts are only those the browser reports (Chrome 157 adds
/// `styleDuration` and `forcedStyleDuration`): a missing one is left out,
/// never 0 (#152). `cls` holds every shift not caused by input, of which
/// [`layout_shift`] makes the score. An image is oversized by the pixels of
/// its file, which `naturalWidth` divides by the density of a `srcset`'s
/// candidate, and by the sides of its box, which a turned one's bounding box
/// exceeds (#452). The body of a function of `since` and `files`, see
/// [`snippet`].
const SNIPPET: &str = concat!(
    crate::util::js::slice_text!(),
    r#"
    const types = (window.PerformanceObserver && PerformanceObserver.supportedEntryTypes) || [];
    const take = type => {
        if (!types.includes(type)) return null;
        const observer = new PerformanceObserver(() => {});
        observer.observe({ type, buffered: true });
        const entries = observer.takeRecords(); observer.disconnect();
        return entries;
    };
    const ms = n => n == null || !isFinite(n) ? null : Math.round(n * 10) / 10;
    const url = text => !text ? null : text.length > 150 ? bcmSlice(text, 0, 149) + '…' : text;
    const describe = el => {
        if (!el || !el.tagName) return null;
        let name = el.localName; const id = el.getAttribute('id');
        if (id) name += '#' + id;
        else if (el.classList && el.classList.length) name += '.' + Array.from(el.classList).slice(0, 2).join('.');
        return name;
    };
    const top = (items, key) => items.sort((a, b) => b[key] - a[key]).slice(0, 5);
    const nav = performance.getEntriesByType('navigation')[0];
    const ttfb = nav ? nav.responseStart : null;
    const document_ = nav ? {
        ttfb_ms: ms(nav.responseStart), server_ms: ms(nav.responseStart - nav.requestStart),
        redirect_ms: ms(nav.redirectEnd - nav.redirectStart), transfer_size: nav.transferSize,
        encoded_body_size: nav.encodedBodySize, decoded_body_size: nav.decodedBodySize,
    } : null;
    const resources = performance.getEntriesByType('resource');
    const lcps = take('largest-contentful-paint');
    let lcp = null;
    if (lcps && lcps.length) {
        const entry = lcps[lcps.length - 1], start = ttfb || 0, lcpEl = entry.element;
        const res = entry.url ? resources.find(r => r.name === entry.url) : null;
        const loadStart = res ? (res.requestStart || res.startTime) : null, loadEnd = res ? res.responseEnd : null;
        const discovery = lcpEl && lcpEl.localName === 'img' ? {
            lazy_loaded: lcpEl.loading === 'lazy' || lcpEl.getAttribute('loading') === 'lazy',
            fetch_priority: lcpEl.fetchPriority || lcpEl.getAttribute('fetchpriority') || 'auto',
        } : null;
        lcp = { time_ms: ms(entry.startTime), element: describe(lcpEl), url: url(entry.url), size: entry.size,
            breakdown: { ttfb_ms: ms(start), load_delay_ms: res ? ms(Math.max(0, loadStart - start)) : null,
                load_duration_ms: res ? ms(loadEnd - loadStart) : null,
                render_delay_ms: ms(entry.startTime - (res ? Math.max(loadEnd, start) : start)) },
            ...(discovery ? { discovery } : {}) };
    }
    const events = take('event');
    const interactions = events && events.filter(e => e.interactionId > 0 || ['click', 'keydown', 'pointerdown', 'pointerup'].includes(e.name));
    const worstIn = interactions && interactions.length ? top(interactions.slice(), 'duration')[0] : null;
    const worstEvent = worstIn && worstIn.interactionId
        ? interactions.filter(e => e.interactionId === worstIn.interactionId)
            .sort((a, b) => (b.processingEnd - b.processingStart) - (a.processingEnd - a.processingStart))[0]
        : worstIn;
    const inp = worstEvent ? {
        duration_ms: ms(worstEvent.duration), name: worstEvent.name, target: describe(worstEvent.target),
        input_delay_ms: ms(worstEvent.processingStart - worstEvent.startTime),
        processing_ms: ms(worstEvent.processingEnd - worstEvent.processingStart),
        presentation_delay_ms: ms(Math.max(0, worstEvent.startTime + worstEvent.duration - worstEvent.processingEnd)),
    } : null;
    const shifts = take('layout-shift');
    const cls = shifts && { shifts: shifts.filter(s => !s.hadRecentInput).map(s => ({ value: s.value, at_ms: ms(s.startTime),
        moved: (s.sources || []).map(x => describe(x.node)).filter(Boolean).slice(0, 3) })) };
    const allBlocking = resources.filter(r => r.renderBlockingStatus === 'blocking');
    const blocking = resources.some(r => 'renderBlockingStatus' in r)
        ? top(allBlocking.map(r => ({ url: url(r.name), type: r.initiatorType, duration_ms: ms(r.duration), end_ms: ms(r.responseEnd) })), 'duration_ms')
        : null;
    // The browser keeps the frames since the page loaded: those that ended
    // before the profile started are not its (#159).
    const from = since == null ? -Infinity : since - performance.timeOrigin;
    const frames = take('long-animation-frame')?.filter(f => f.startTime + f.duration >= from) ?? null;
    const longFrames = frames && top(frames.map(f => {
        const end = f.startTime + f.duration;
        const styleAndLayout = f.styleAndLayoutStart > 0 ? end - f.styleAndLayoutStart : null;
        const frame = { at_ms: ms(f.startTime), duration_ms: ms(f.duration),
            script_ms: ms(Array.from(f.scripts || []).reduce((sum, s) => sum + s.duration, 0)) };
        if ('blockingDuration' in f) frame.blocking_ms = ms(f.blockingDuration);
        if (f.renderStart > 0) frame.render_ms = ms(end - f.renderStart);
        if (styleAndLayout != null) frame.style_and_layout_ms = ms(styleAndLayout);
        if ('styleDuration' in f) {
            frame.style_ms = ms(f.styleDuration);
            if (styleAndLayout != null) frame.layout_ms = ms(Math.max(0, styleAndLayout - f.styleDuration));
        }
        if ('forcedStyleDuration' in f) frame.forced_style_ms = ms(f.forcedStyleDuration);
        return frame;
    }), 'duration_ms');
    const scripts = frames && top(frames.flatMap(f => Array.from(f.scripts || [])).map(s => ({
        url: url(s.sourceURL), function: s.sourceFunctionName || null, invoker: s.invoker || null,
        duration_ms: ms(s.duration), at_ms: ms(s.startTime),
        ...('forcedStyleAndLayoutDuration' in s ? { forced_style_and_layout_ms: ms(s.forcedStyleAndLayoutDuration) } : {}) })), 'duration_ms');
    const slowest = top(resources.map(r => ({ url: url(r.name), type: r.initiatorType,
        duration_ms: ms(r.duration), transfer_size: r.transferSize })), 'duration_ms');
    const domSize = (() => {
        let nodes = 0, maxDepth = 0, maxChildren = 0, widest = null;
        const html = native(document, 'documentElement'), stack = html ? [[html, 1]] : [];
        while (stack.length) {
            const [node, depth] = stack.pop();
            nodes++;
            if (depth > maxDepth) maxDepth = depth;
            const children = node.children;
            if (children && children.length) {
                if (children.length > maxChildren) { maxChildren = children.length; widest = describe(node); }
                for (let i = children.length - 1; i >= 0; i--) stack.push([children[i], depth + 1]);
            }
        }
        return { nodes, max_depth: maxDepth, widest_element: widest, max_children: maxChildren };
    })();
    const dpr = window.devicePixelRatio || 1;
    const AXES = { x: '1, 0, 0', y: '0, 1, 0', z: '0, 0, 1' };
    const ownTurn = ({ rotate, scale, transform }) => {
        let turn = new DOMMatrix();
        if (rotate && rotate !== 'none') {
            const axis = rotate.split(' '), angle = axis.pop();
            turn = turn.multiply(new DOMMatrix(`rotate3d(${axis.length === 3 ? axis.join(', ') : AXES[axis[0] || 'z']}, ${angle})`));
        }
        if (scale && scale !== 'none') { const [x, y = x] = scale.split(' '); turn = turn.multiply(new DOMMatrix(`scale(${x}, ${y})`)); }
        return transform === 'none' ? turn : turn.multiply(new DOMMatrix(transform));
    };
    const sidesOf = (el, r) => {
        const bounds = [r.width, r.height], box = [el.offsetWidth, el.offsetHeight];
        if (bounds.every((side, i) => Math.abs(side - box[i]) <= 1)) return bounds;
        let turn = new DOMMatrix();
        for (let at = el; at; at = flatParent(at)) turn = ownTurn(styleOf(at)).multiply(turn);
        const none = n => Math.abs(n) < 0.001;
        if (none(turn.b) && none(turn.c) || none(turn.a) && none(turn.d)) return bounds;
        return [box[0] * Math.hypot(turn.a, turn.b), box[1] * Math.hypot(turn.c, turn.d)];
    };
    const pageImages = Array.from(native(document, 'querySelectorAll')('img'));
    const fileOf = files === null ? filePixels : (_, at) => files.length === pageImages.length ? files[at] : null;
    const allImages = pageImages.map((img, at) => {
        const r = img.getBoundingClientRect();
        if (r.width <= 0 || r.height <= 0 || !img.complete || !img.naturalWidth) return null;
        const pixels = fileOf(img, at) || [img.naturalWidth, img.naturalHeight], sides = sidesOf(img, r);
        const natural = pixels[0] * pixels[1], shown = sides[0] * sides[1] * dpr * dpr;
        const oversized = natural > shown * 2 && natural - shown > 100000;
        const missing = !img.hasAttribute('width') || !img.hasAttribute('height');
        if (!oversized && !missing) return null;
        return { element: describe(img), url: url(img.currentSrc || img.src),
            rendered_px: sides.map(Math.round), natural_px: pixels,
            oversized, missing_dimensions: missing, _waste: Math.max(0, natural - shown) };
    }).filter(Boolean);
    const images = top(allImages.slice(), '_waste').map(({ _waste, ...rest }) => rest);
    const byOrigin = new Map();
    for (const r of resources) {
        let origin = null;
        try { const u = new URL(r.name, location.href); if (u.origin !== location.origin && /^https?:$/.test(u.protocol)) origin = u.origin; } catch (e) {}
        if (!origin) continue;
        const entry = byOrigin.get(origin) || { origin, requests: 0, transfer_size: 0, total_duration_ms: 0 };
        entry.requests++;
        entry.transfer_size += r.transferSize || 0;
        entry.total_duration_ms = ms(entry.total_duration_ms + (r.duration || 0));
        byOrigin.set(origin, entry);
    }
    const thirdParties = top(Array.from(byOrigin.values()), 'total_duration_ms');
    return { document: document_, lcp, inp, cls, render_blocking: blocking, long_frames: longFrames, long_scripts: scripts, slowest_resources: slowest,
        dom_size: domSize, images, third_parties: thirdParties,
        totals: { images: allImages.length, render_blocking: allBlocking.length,
            blocked_until_ms: ms(allBlocking.reduce((last, r) => Math.max(last, r.responseEnd), 0)) },
        lcp_supported: types.includes('largest-contentful-paint'), inp_supported: types.includes('event') };
"#
);

/// The page's clock (Unix time, ms) when a profile starts: [`snippet`]
/// keeps the long frames that ended after it (#159).
pub(crate) const CLOCK: &str = "performance.timeOrigin + performance.now()";

/// The insights snippet for a window that started at `since` (the page's
/// [`CLOCK`] then): long frames, and their scripts, that ended before it
/// are left out. `None` keeps every frame since the page loaded, for a
/// window that starts with a load (a reload, `lighthouse_report`). A page
/// that navigated since keeps all of its own.
pub(crate) fn snippet(since: Option<f64>) -> String {
    told(since, &Value::Null)
}

/// [`snippet`], told the sizes of the images' `files`, unless `null`.
fn told(since: Option<f64>, files: &Value) -> String {
    let since = json!(since);
    format!(
        "((since, files) => {{ {NATIVE} {COMPOSED} {FILE_PIXELS} {SNIPPET} }})({since}, {files})"
    )
}

/// Declares `filePixels(img)`: the size of the file of an image chosen from a
/// `srcset` or a `<picture>`, or `null`. Another image of the same URL has it,
/// and at once: the browser asks no server for what the page shows. Chrome does
/// so for the page's own scripts alone, not in the world of the server's
/// ([`crate::util::js::WORLD`]), where that image has nothing yet. Its parent is
/// asked for by a selector: of a form, whose fields take the place of its
/// properties, those scripts read no other (#462).
const FILE_PIXELS: &str = r#"const filePixels = img => {
        if (!img.hasAttribute('srcset') && !img.matches('picture > img')) return null;
        const file = native(document, 'createElement')('img');
        if (img.crossOrigin !== null) file.crossOrigin = img.crossOrigin;
        file.src = img.currentSrc;
        const known = file.complete && file.naturalWidth ? [file.naturalWidth, file.naturalHeight] : null;
        file.removeAttribute('src');
        return known;
    };"#;

/// The sizes of the files of the page's images ([`FILE_PIXELS`]), in their
/// order.
fn files() -> String {
    format!(
        "(() => {{ {NATIVE} {FILE_PIXELS} return [...native(document, 'querySelectorAll')('img')].map(img => img.complete ? filePixels(img) : null); }})()"
    )
}

/// The insights of the page of the Chrome `target`, annotated ([`annotate`]).
/// Of one that cannot be read, or that `held` says is not to be asked, a note
/// saying why alone: what the trace gives is added to it.
pub(crate) async fn of_chrome(
    target: &CdpTarget,
    since: Option<f64>,
    held: Option<String>,
) -> Value {
    let found = match held {
        Some(why) => Err(why),
        None => read(target, since).await.map_err(|e| e.to_string()),
    };
    let missing = |why| json!({"notes": [format!("the page could not be read, so only what the trace gives is here: {why}")]});
    found.map_or_else(missing, annotate)
}

/// What [`snippet`] says of the page of the Chrome `target`, told the sizes of
/// its images' files, which its own scripts are asked for.
async fn read(target: &CdpTarget, since: Option<f64>) -> Result<Value, CallToolError> {
    let files = crate::handler::page_value(target, &files()).await;
    let files = files.unwrap_or_else(|_| json!([]));
    crate::handler::snippet_value(target, &told(since, &files)).await
}

/// The page's insights with notes for what the browser does not report,
/// and the findings they show.
fn annotate(found: Value) -> Value {
    annotated(found, NO_RENDER_BLOCKING)
}

/// Why `render_blocking` is `null` on a browser without
/// `renderBlockingStatus`.
const NO_RENDER_BLOCKING: &str =
    "this browser does not say which requests block rendering (renderBlockingStatus)";

/// Why `render_blocking` is `null` on Firefox, whatever it reports.
const FIREFOX_RENDER_BLOCKING: &str = "Firefox does not say which requests block rendering: Firefox 162 calls a stylesheet and a script of the head non-blocking (renderBlockingStatus), which Chrome calls blocking";

/// [`annotate`] on Firefox: its render-blocking requests are `null`, with
/// a note, not the empty list its `renderBlockingStatus` gives. Firefox
/// 162 reports one, but a stylesheet and a synchronous script of the
/// head as `non-blocking`, where Chrome reports them `blocking`: the
/// insights said that nothing blocked rendering.
pub(crate) fn annotate_on_firefox(mut found: Value) -> Value {
    if let Some(object) = found.as_object_mut() {
        object.insert("render_blocking".into(), Value::Null);
    }
    annotated(found, FIREFOX_RENDER_BLOCKING)
}

/// [`annotate`], `render_blocking` explained by `render_blocking` when it
/// is `null`.
fn annotated(mut found: Value, render_blocking: &str) -> Value {
    let lcp_supported = found.get("lcp_supported") == Some(&Value::Bool(true));
    let inp_unsupported = found.get("inp_supported") == Some(&Value::Bool(false));
    let supported = (lcp_supported, inp_unsupported);
    if let Some(shifts) = found["cls"]["shifts"].as_array() {
        found["cls"] = layout_shift(shifts);
    }
    let notes = missing_notes(&found, supported, render_blocking);
    let findings: Vec<String> = [
        lcp_finding(&found["lcp"]),
        lcp_discovery_finding(&found["lcp"]),
        inp_finding(&found["inp"]),
        cls_finding(&found["cls"]),
        server_finding(&found["document"]),
        compression_finding(&found["document"]),
        blocking_finding(&found["render_blocking"], &found["totals"]),
        dom_finding(&found["dom_size"]),
        image_finding(&found["images"], &found["totals"]),
    ]
    .into_iter()
    .flatten()
    .collect();
    let Some(object) = found.as_object_mut() else {
        return found;
    };
    object.remove("totals");
    object.remove("lcp_supported");
    object.remove("inp_supported");
    if !findings.is_empty() {
        object.insert("findings".into(), json!(findings));
    }
    if !notes.is_empty() {
        object.insert("notes".into(), json!(notes));
    }
    found
}

/// Most unused bytes of JavaScript or CSS before it is a finding.
const UNUSED_CODE_BYTES: u64 = 50_000;

/// Most forced-reflow time (ms) before it is a finding.
const FORCED_REFLOW_MS: f64 = 30.0;

/// Appends `text` to the list `list` (`findings`, `notes`) of `object`.
fn push(object: &mut serde_json::Map<String, Value>, list: &str, text: String) {
    let entries = object.entry(list).or_insert_with(|| json!([]));
    if let Some(entries) = entries.as_array_mut() {
        entries.push(json!(text));
    }
}

/// Adds the section `key` to `insights` with its findings, or `null` and a
/// note saying why it is missing.
fn add_section(insights: &mut Value, key: &str, section: Result<(Value, Vec<String>), String>) {
    let Some(object) = insights.as_object_mut() else {
        return;
    };
    match section {
        Ok((value, findings)) => {
            for finding in findings {
                push(object, "findings", finding);
            }
            object.insert(key.into(), value);
        }
        Err(why) => {
            object.insert(key.into(), Value::Null);
            push(object, "notes", format!("{key} is null: {why}"));
        }
    }
}

/// Adds `unused_code` to `insights` (Chrome's coverage of a reload, see
/// `tracing::coverage`) with a finding when much of it went unused, or
/// `null` and a note saying why it is missing.
pub(crate) fn add_unused_code(insights: &mut Value, unused: Result<Value, String>) {
    let section = unused.map(|unused| {
        let findings = unused_code_findings(&unused);
        (unused, findings)
    });
    add_section(insights, "unused_code", section);
}

/// Adds `forced_reflows` to `insights` (from Chrome's trace) with a finding
/// when they took long, or `null` and a note saying why it is missing.
/// Without forced reflows to name, a long frame mostly spent on style and
/// layout is a finding instead (#152): with them, it would repeat theirs.
pub(crate) fn add_forced_reflows(insights: &mut Value, reflows: Result<Value, String>) {
    let traced = reflows
        .as_ref()
        .is_ok_and(|reflows| reflows["count"].as_u64().is_some_and(|n| n > 0));
    let style = if traced {
        None
    } else {
        style_frame_finding(&insights["long_frames"])
    };
    let section = reflows.map(|reflows| {
        let findings = forced_reflow_finding(&reflows).into_iter().collect();
        (reflows, findings)
    });
    add_section(insights, "forced_reflows", section);
    if let (Some(finding), Some(object)) = (style, insights.as_object_mut()) {
        push(object, "findings", finding);
    }
}

/// Shortest long frame (ms) a style and layout finding names.
const STYLE_FRAME_MS: f64 = 50.0;

/// The longest frame of at least [`STYLE_FRAME_MS`] that spent half its
/// time or more on style and layout: style plus forced style where the
/// browser tells them apart, else style and layout together.
fn style_frame_finding(frames: &Value) -> Option<String> {
    frames.as_array()?.iter().find_map(|frame| {
        let duration = frame["duration_ms"].as_f64()?;
        let style = match frame["style_ms"].as_f64() {
            Some(style) => style + frame["forced_style_ms"].as_f64().unwrap_or(0.0),
            None => frame["style_and_layout_ms"].as_f64()?,
        };
        (duration >= STYLE_FRAME_MS && style * 2.0 >= duration).then(|| {
            format!(
                "a {} ms frame at {} ms spent {} ms on style and layout",
                shown(&frame["duration_ms"]),
                shown(&frame["at_ms"]),
                (style * 10.0).round() / 10.0
            )
        })
    })
}

/// Forced reflows over [`FORCED_REFLOW_MS`], with the call site that
/// forced most.
fn forced_reflow_finding(reflows: &Value) -> Option<String> {
    let total = reflows["total_ms"].as_f64()?;
    if total <= FORCED_REFLOW_MS {
        return None;
    }
    let site = &reflows["top_call_sites"][0];
    let function = site["function"]
        .as_str()
        .filter(|f| !f.is_empty())
        .unwrap_or("(anonymous)");
    let at = format!(
        "{}:{}",
        site["url"].as_str().unwrap_or_default(),
        site["line"]
    );
    let mostly = if site.is_object() {
        format!(", mostly {function} ({at})")
    } else {
        String::new()
    };
    Some(format!(
        "forced reflows took {} ms in {} layouts or style recalculations{mostly}",
        shown(&reflows["total_ms"]),
        reflows["count"]
    ))
}

/// Unused JavaScript or CSS over [`UNUSED_CODE_BYTES`], with the file that
/// wastes most.
fn unused_code_findings(unused: &Value) -> Vec<String> {
    let kib = |bytes: u64| (bytes as f64 / 1024.0).round();
    let mut findings = Vec::new();
    for (kind, key, what) in [
        ("js", "unused_js_bytes", "of JavaScript never ran"),
        ("css", "unused_css_bytes", "of CSS matched nothing"),
    ] {
        let bytes = unused[key].as_u64().unwrap_or(0);
        if bytes <= UNUSED_CODE_BYTES {
            continue;
        }
        let first = unused["top_unused"]
            .as_array()
            .and_then(|rows| rows.iter().find(|r| r["kind"] == kind))
            .map(|r| {
                let url = r["url"].as_str().unwrap_or_default();
                let part = r["unused_bytes"].as_u64().unwrap_or(0);
                let whole = r["total_bytes"].as_u64().unwrap_or(0);
                format!(" (first: {url}, {} KiB of {} KiB)", kib(part), kib(whole))
            })
            .unwrap_or_default();
        findings.push(format!("{} KiB {what} during the load{first}", kib(bytes)));
    }
    findings
}

/// Why each `null` section is missing.
fn missing_notes(
    found: &Value,
    (lcp_supported, inp_unsupported): (bool, bool),
    render_blocking: &str,
) -> Vec<String> {
    let lcp = if lcp_supported {
        "the page painted no largest-contentful-paint candidate yet"
    } else {
        "this browser does not report largest-contentful-paint"
    };
    let mut notes: Vec<String> = [
        ("document", "the page has no navigation timing"),
        ("lcp", lcp),
        ("cls", "this browser does not report layout shifts"),
        ("render_blocking", render_blocking),
        ("long_frames", "this browser does not report long animation frames, which split a long frame into script, style, layout and render"),
        ("long_scripts", "this browser does not report long animation frames, which name the scripts of long tasks"),
    ]
    .into_iter()
    .filter(|(key, _)| found[*key].is_null())
    .map(|(key, why)| format!("{key} is null: {why}"))
    .collect();
    if inp_unsupported && found["inp"].is_null() {
        notes.push("inp is null: this browser does not report event timing".into());
    }
    notes
}

/// `value` as JSON prints it (`4200`, `0.3`).
fn shown(value: &Value) -> String {
    value.to_string()
}

/// The rating of `value` against web.dev's thresholds: `None` when good.
fn rating(value: f64, (needs_improvement, poor): (f64, f64)) -> Option<String> {
    if value > poor {
        Some(format!("poor, over {poor}"))
    } else if value > needs_improvement {
        Some(format!("needs improvement, over {needs_improvement}"))
    } else {
        None
    }
}

/// The phase in `from` that took longest (`", mostly its <name> (<ms> ms)"`).
fn longest_phase(from: &Value, phases: &[(&str, &str)]) -> String {
    let longest = phases
        .iter()
        .filter_map(|(key, name)| Some((from[*key].as_f64()?, *name, *key)))
        .max_by(|a, b| a.0.total_cmp(&b.0));
    longest
        .map(|(_, name, key)| format!(", mostly its {name} ({} ms)", shown(&from[key])))
        .unwrap_or_default()
}

/// A slow LCP, with its element and the phase that took longest.
fn lcp_finding(lcp: &Value) -> Option<String> {
    let rated = rating(lcp["time_ms"].as_f64()?, (2500.0, 4000.0))?;
    let element = lcp["element"].as_str().unwrap_or("an element");
    let phase = longest_phase(
        &lcp["breakdown"],
        &[
            ("ttfb_ms", "server response"),
            ("load_delay_ms", "load delay"),
            ("load_duration_ms", "load"),
            ("render_delay_ms", "render delay"),
        ],
    );
    Some(format!(
        "LCP is {} ms ({rated}): {element}{phase}",
        shown(&lcp["time_ms"])
    ))
}

/// An LCP image whose attributes delay its discovery (`loading="lazy"`).
fn lcp_discovery_finding(lcp: &Value) -> Option<String> {
    if lcp["discovery"]["lazy_loaded"].as_bool() != Some(true) {
        return None;
    }
    let element = lcp["element"].as_str().unwrap_or("img");
    Some(format!(
        "LCP image ({element}) has loading=\"lazy\", which delays its discovery"
    ))
}

/// A slow Interaction to Next Paint (INP), with the event, target and dominant phase.
fn inp_finding(inp: &Value) -> Option<String> {
    let rated = rating(inp["duration_ms"].as_f64()?, (200.0, 500.0))?;
    let event = inp["name"].as_str().unwrap_or("interaction");
    let target = inp["target"]
        .as_str()
        .map(|t| format!(" ({t})"))
        .unwrap_or_default();
    let phase = longest_phase(
        inp,
        &[
            ("input_delay_ms", "input delay"),
            ("processing_ms", "processing"),
            ("presentation_delay_ms", "presentation delay"),
        ],
    );
    Some(format!(
        "INP is {} ms ({rated}) on {event}{target}{phase}",
        shown(&inp["duration_ms"])
    ))
}

/// A large or deeply nested DOM tree (over 1 500 nodes or depth 32).
fn dom_finding(dom: &Value) -> Option<String> {
    let nodes = dom["nodes"].as_u64()?;
    let depth = dom["max_depth"].as_u64()?;
    if nodes <= 1500 && depth <= 32 {
        return None;
    }
    let widest = dom["widest_element"].as_str().unwrap_or("element");
    let children = dom["max_children"].as_u64().unwrap_or(0);
    Some(format!(
        "DOM has {nodes} nodes (max depth {depth}, widest element {widest} with {children} children)"
    ))
}

/// Images that are oversized or lack explicit `width`/`height` attributes:
/// how many the page has (`totals`), of which `images` lists 5 at most.
fn image_finding(images: &Value, totals: &Value) -> Option<String> {
    let list = images.as_array().filter(|a| !a.is_empty())?;
    let first = list[0]["element"].as_str().unwrap_or("img");
    Some(format!(
        "{} image(s) are oversized or lack width/height attributes (first: {first})",
        totals["images"].as_u64()?
    ))
}

/// A session window of layout shifts closes after a second without one,
/// or five seconds after it opened (ms), as web.dev defines CLS.
const SHIFT_GAP_MS: f64 = 1_000.0;
const SHIFT_WINDOW_MS: f64 = 5_000.0;

/// Of layout shifts `(ms, score)` in time order, the session window with
/// the largest sum, which is the page's CLS (web.dev, Lighthouse): where it
/// is in `shifts`, and its sum. The one rule for the insights and for
/// `lighthouse_report`'s metric (#359: the insights added every shift up).
pub(crate) fn largest_window(shifts: &[(f64, f64)]) -> (std::ops::Range<usize>, f64) {
    let (mut largest, mut opened, mut sum) = ((0..0, 0.0), 0, 0.0);
    for (i, (at, score)) in shifts.iter().enumerate() {
        let closed = |last: &(f64, f64)| {
            at - last.0 > SHIFT_GAP_MS || at - shifts[opened].0 > SHIFT_WINDOW_MS
        };
        if i > 0 && closed(&shifts[i - 1]) {
            (opened, sum) = (i, 0.0);
        }
        sum += score;
        if sum > largest.1 {
            largest = (opened..i + 1, sum);
        }
    }
    largest
}

/// Most layout shifts the insights list.
const MAX_CULPRITS: usize = 5;

/// The insights' `cls` from the page's `shifts` (`{value, at_ms, moved}`,
/// in time order): the `score` of the [`largest_window`] and its largest
/// shifts, the `culprits` of that score.
fn layout_shift(shifts: &[Value]) -> Value {
    let rounded = |value: f64| (value * 1000.0).round() / 1000.0;
    let read = |shift: &Value, key: &str| shift[key].as_f64().unwrap_or_default();
    let timed: Vec<(f64, f64)> = shifts
        .iter()
        .map(|shift| (read(shift, "at_ms"), read(shift, "value")))
        .collect();
    let (window, score) = largest_window(&timed);
    let mut culprits: Vec<Value> = shifts[window]
        .iter()
        .map(|shift| {
            json!({"value": rounded(read(shift, "value")), "at_ms": shift["at_ms"], "moved": shift["moved"]})
        })
        .filter(|shift| read(shift, "value") > 0.0)
        .collect();
    culprits.sort_by(|a, b| read(b, "value").total_cmp(&read(a, "value")));
    culprits.truncate(MAX_CULPRITS);
    json!({"score": rounded(score), "culprits": culprits})
}

/// A high CLS, with what its largest shift moved.
fn cls_finding(cls: &Value) -> Option<String> {
    let rated = rating(cls["score"].as_f64()?, (0.1, 0.25))?;
    let moved: Vec<&str> = cls["culprits"][0]["moved"]
        .as_array()
        .map(|m| m.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let what = if moved.is_empty() {
        String::new()
    } else {
        format!(": the largest shift moved {}", moved.join(", "))
    };
    Some(format!("CLS is {} ({rated}){what}", shown(&cls["score"])))
}

/// A slow server response for the document (over 600 ms, web.dev's TTFB
/// guidance minus the network).
fn server_finding(document: &Value) -> Option<String> {
    let server = document["server_ms"].as_f64()?;
    (server > 600.0).then(|| {
        format!(
            "the server took {} ms to answer the document",
            shown(&document["server_ms"])
        )
    })
}

/// A document over 10 KB sent without compression.
fn compression_finding(document: &Value) -> Option<String> {
    let encoded = document["encoded_body_size"].as_u64()?;
    let decoded = document["decoded_body_size"].as_u64()?;
    (encoded == decoded && decoded > 10_000)
        .then(|| format!("the document ({decoded} bytes) is sent uncompressed"))
}

/// Requests that held the first render back: how many, and until when
/// (`totals`), of which `blocking` lists 5 at most.
fn blocking_finding(blocking: &Value, totals: &Value) -> Option<String> {
    blocking.as_array().filter(|r| !r.is_empty())?;
    Some(format!(
        "{} render-blocking request(s) delayed the first render until {} ms",
        totals["render_blocking"].as_u64()?,
        totals["blocked_until_ms"].as_f64()?
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::cdp_domains::own_world::snippet_of;

    fn fixture(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    /// ISSUE-56: forced reflows join the insights with a finding over
    /// 30 ms, naming the call site that forced most; without a trace they
    /// are null with a note.
    #[test]
    fn forced_reflows_add_a_finding_or_a_note() {
        let reflows = json!({"count": 400, "total_ms": 42.5, "top_call_sites": [
            {"function": "thrash", "url": "http://a/t.js", "line": 6, "count": 400, "total_ms": 42.5}]});
        let mut insights = json!({});
        add_forced_reflows(&mut insights, Ok(reflows.clone()));
        assert_eq!(insights["forced_reflows"], reflows);
        assert_eq!(
            insights["findings"],
            json!([
                "forced reflows took 42.5 ms in 400 layouts or style recalculations, mostly thrash (http://a/t.js:6)"
            ])
        );
        let mut light = json!({});
        add_forced_reflows(
            &mut light,
            Ok(json!({"count": 2, "total_ms": 1.0, "top_call_sites": []})),
        );
        assert!(light.get("findings").is_none(), "{light}");
        let mut none = json!({});
        add_forced_reflows(&mut none, Err("no trace".into()));
        assert_eq!(none["notes"], json!(["forced_reflows is null: no trace"]));
    }

    /// ISSUE-54: unused code joins the insights with a finding over 50 KB
    /// of JavaScript or CSS; without it, it is null with a note saying why.
    #[test]
    fn unused_code_adds_a_finding_or_a_note() {
        let unused = json!({"unused_js_bytes": 80_000, "unused_css_bytes": 20_000, "top_unused": [
            {"url": "http://a/app.js", "kind": "js", "total_bytes": 100_000, "unused_bytes": 80_000, "unused_percent": 80.0}]});
        let mut insights = json!({"findings": ["LCP is slow"]});
        add_unused_code(&mut insights, Ok(unused.clone()));
        assert_eq!(insights["unused_code"], unused);
        assert_eq!(
            insights["findings"],
            json!([
                "LCP is slow",
                "78 KiB of JavaScript never ran during the load (first: http://a/app.js, 78 KiB of 98 KiB)"
            ])
        );
        let mut quiet = json!({});
        add_unused_code(&mut quiet, Err("it needs action: 'reload'".into()));
        assert_eq!(quiet["unused_code"], Value::Null);
        assert_eq!(
            quiet["notes"],
            json!(["unused_code is null: it needs action: 'reload'"])
        );
        assert!(quiet.get("findings").is_none(), "{quiet}");
    }

    /// #452: an image is measured by the pixels of its file, which a
    /// `srcset`'s density divides in `naturalWidth`, and by the sides of its
    /// box, which the bounds of a turned one exceed; what the page names as
    /// `document`'s own takes nothing's place.
    #[test]
    fn an_image_is_measured_by_its_file_and_its_box() {
        let snippet = snippet(None);
        for part in [
            NATIVE,
            COMPOSED,
            "file.src = img.currentSrc;",
            "const fileOf = files === null ? filePixels : ",
            "const pixels = fileOf(img, at) || [img.naturalWidth, img.naturalHeight], sides = sidesOf(img, r);",
            "rendered_px: sides.map(Math.round), natural_px: pixels",
        ] {
            assert!(snippet.contains(part), "{part}");
        }
    }

    /// #443 (Chrome): the size of an image's file is asked of the page's own
    /// scripts, as Chrome tells it at once to them alone, and told to the
    /// insights, which run apart from them; a page that does not say leaves
    /// each image the size it has there.
    #[tokio::test]
    async fn chrome_asks_the_pages_scripts_for_the_images_files() {
        use crate::handler::cdp_domains::tests::{mock_handler, spawn_recording_mock};
        for (said, told) in [
            (
                json!({"type": "object", "value": [[800, 600], null]}),
                "[[800,600],null]",
            ),
            (json!({"type": "undefined"}), "null"),
        ] {
            // Given a page that says the size of its first image's file
            let mock = spawn_recording_mock().await;
            mock.respond_with("Runtime.evaluate", move |params| {
                match params["expression"] == files() {
                    true => json!({"result": {"result": said}}),
                    false => json!({"result": {"result": {"type": "object", "value": {}}}}),
                }
            });
            let handler = mock_handler(mock.http_port);
            let session = handler.session(None).await.unwrap();
            let target = session.target(None).await.unwrap();
            // When its insights are read
            of_chrome(&target, Some(7.5), None).await;
            // Then they were told it
            let sent = mock.commands_named("Runtime.evaluate");
            let insights = snippet_of(&sent.last().unwrap().params);
            assert!(
                insights.ends_with(&format!("}})(7.5, {told})")),
                "{insights}"
            );
        }
    }

    /// The insights of a page that cannot be read say why, and take what the
    /// trace gives; one that is held is not asked, as each question would wait.
    #[tokio::test]
    async fn a_page_that_cannot_be_read_says_why() {
        use crate::handler::cdp_domains::tests::{mock_handler, spawn_recording_mock};
        for (held, why, asked) in [
            (Some("a dialog".to_string()), "a dialog", false),
            (None, "Boom", true),
        ] {
            // Given a page whose snippets throw
            let mock = spawn_recording_mock().await;
            let thrown = json!({"result": {"type": "undefined"}, "exceptionDetails": {"exception": {"description": "Boom"}}});
            mock.respond_with("Runtime.evaluate", move |_| json!({"result": thrown}));
            let handler = mock_handler(mock.http_port);
            let session = handler.session(None).await.unwrap();
            let target = session.target(None).await.unwrap();
            mock.clear_commands();
            // When its insights are read
            let mut insights = of_chrome(&target, None, held).await;
            add_forced_reflows(&mut insights, Ok(json!({"count": 0})));
            // Then they say why, and have what the trace gave
            assert!(insights["notes"][0].as_str().unwrap().ends_with(why));
            assert_eq!(insights["forced_reflows"]["count"], 0);
            assert_eq!(!mock.commands_named("Runtime.evaluate").is_empty(), asked);
        }
    }

    /// ISSUE-22: Chrome reports every section; nothing is noted missing.
    #[test]
    fn chrome_insights_are_complete() {
        let mut found = fixture(include_str!(
            "../../tests/fixtures/insights/chrome-wikipedia.json"
        ));
        found["totals"] = json!({"images": 0, "render_blocking": 2, "blocked_until_ms": 160});
        let insights = annotate(found);
        assert!(insights.get("notes").is_none(), "{insights}");
        assert!(insights.get("lcp_supported").is_none(), "{insights}");
        assert_eq!(insights["lcp"]["element"], "p#mwSw");
        assert!(insights["render_blocking"].as_array().unwrap().len() <= 5);
        let findings = insights["findings"].as_array().unwrap();
        assert!(
            findings.iter().any(|f| f
                .as_str()
                .unwrap()
                .starts_with("2 render-blocking request(s)")),
            "{insights}"
        );
    }

    /// ISSUE-22: what Firefox does not report is null with a note saying
    /// why, never an empty list that reads as \"none found\".
    #[test]
    fn firefox_insights_note_what_is_missing() {
        let found = fixture(include_str!(
            "../../tests/fixtures/insights/firefox-wikipedia.json"
        ));
        let insights = annotate(found);
        assert_eq!(insights["lcp"]["breakdown"]["load_delay_ms"], 212);
        let notes: Vec<&str> = insights["notes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n.as_str().unwrap())
            .collect();
        assert_eq!(notes.len(), 4, "{notes:?}");
        assert!(notes[0].starts_with("cls is null"), "{notes:?}");
        assert!(notes[1].starts_with("render_blocking is null"), "{notes:?}");
        assert!(notes[2].starts_with("long_frames is null"), "{notes:?}");
        assert!(notes[3].starts_with("long_scripts is null"), "{notes:?}");
    }

    /// Firefox 162 reports `renderBlockingStatus`, but calls a stylesheet
    /// and a script of the head non-blocking: on Firefox the render-
    /// blocking requests stay null, with a note saying why, never the
    /// empty list that read as none found.
    #[test]
    fn firefox_render_blocking_is_not_used() {
        // Given what Firefox 162 answers: an empty render_blocking list
        let mut found = fixture(include_str!(
            "../../tests/fixtures/insights/firefox-wikipedia.json"
        ));
        found["render_blocking"] = json!([]);
        // When it is annotated for Firefox
        let insights = annotate_on_firefox(found);
        // Then render_blocking is null, and the note names Firefox's values
        assert_eq!(insights["render_blocking"], Value::Null);
        let notes = insights["notes"].as_array().unwrap();
        let note = notes
            .iter()
            .filter_map(Value::as_str)
            .find(|n| n.starts_with("render_blocking"));
        assert!(
            note.is_some_and(
                |n| n.contains("calls a stylesheet and a script of the head non-blocking")
            ),
            "{notes:?}"
        );
    }

    /// ISSUE-22: findings from the web.dev thresholds.
    #[test]
    fn findings_follow_the_thresholds() {
        let slow = json!({
            "document": {"ttfb_ms": 900, "server_ms": 800, "redirect_ms": 0, "transfer_size": 52000,
                "encoded_body_size": 51700, "decoded_body_size": 51700},
            "lcp": {"time_ms": 4200, "element": "img#hero", "url": "http://a/hero.jpg",
                "breakdown": {"ttfb_ms": 900, "load_delay_ms": 100, "load_duration_ms": 2900, "render_delay_ms": 300}},
            "cls": {"shifts": [{"value": 0.3, "at_ms": 900, "moved": ["div#ad"]}]},
            "render_blocking": [], "long_scripts": [], "slowest_resources": [], "lcp_supported": true
        });
        let findings = annotate(slow)["findings"].clone();
        assert_eq!(
            findings,
            json!([
                "LCP is 4200 ms (poor, over 4000): img#hero, mostly its load (2900 ms)",
                "CLS is 0.3 (poor, over 0.25): the largest shift moved div#ad",
                "the server took 800 ms to answer the document",
                "the document (51700 bytes) is sent uncompressed"
            ])
        );
        let quiet = json!({"document": null, "lcp": null, "cls": {"shifts": []},
            "render_blocking": [], "long_frames": [], "long_scripts": [], "slowest_resources": [], "lcp_supported": true});
        let insights = annotate(quiet);
        assert!(insights.get("findings").is_none(), "{insights}");
        assert_eq!(
            insights["notes"],
            json!([
                "document is null: the page has no navigation timing",
                "lcp is null: the page painted no largest-contentful-paint candidate yet"
            ])
        );
    }

    /// #359: CLS is the session window of layout shifts with the largest
    /// sum (1 s gap, 5 s at most), as web.dev and `lighthouse_report` have
    /// it, and its culprits are that window's.
    #[test]
    fn cls_is_the_largest_session_window() {
        let shift = |at: f64, value: f64, moved: &str| json!({"value": value, "at_ms": at, "moved": [moved]});
        let cls = |shifts: Vec<Value>| annotate(json!({"cls": {"shifts": shifts}}));
        // Given two windows, each good, that add up to over 0.1
        let two = cls(vec![shift(250.0, 0.0615, "a"), shift(1750.0, 0.0615, "b")]);
        // Then the score is one window's, and no finding
        assert_eq!(two["cls"]["score"], 0.062);
        assert!(two.get("findings").is_none(), "{two}");
        // And a window of small shifts beats a larger shift alone, whose
        // element is no culprit of the score
        let many = cls(vec![
            shift(100.0, 0.09, "alone"),
            shift(3000.0, 0.05, "c"),
            shift(3500.0, 0.06, "d"),
        ]);
        assert_eq!(
            many["cls"],
            json!({"score": 0.11, "culprits": [
                {"value": 0.06, "at_ms": 3500.0, "moved": ["d"]},
                {"value": 0.05, "at_ms": 3000.0, "moved": ["c"]}]})
        );
        assert_eq!(
            many["findings"],
            json!(["CLS is 0.11 (needs improvement, over 0.1): the largest shift moved d"])
        );
        // And a window closes 5 s after it opened, whatever the gap
        let steady: Vec<(f64, f64)> = (0..8).map(|n| (f64::from(n) * 900.0, 0.01)).collect();
        assert_eq!(largest_window(&steady).0, 0..6);
        assert_eq!(cls(vec![])["cls"], json!({"score": 0.0, "culprits": []}));
    }

    /// ISSUE-53: insights include INP, LCP discovery, DOM size, oversized or
    /// unsized images and third-party origins, with findings when they cross
    /// the thresholds.
    #[test]
    fn inp_discovery_dom_images_and_third_parties_produce_findings() {
        assert!(
            SNIPPET.contains("const events = take('event');"),
            "{SNIPPET}"
        );
        assert!(
            SNIPPET.contains("dom_size: domSize, images, third_parties: thirdParties"),
            "{SNIPPET}"
        );
        let page = json!({
            "document": {"ttfb_ms": 50, "server_ms": 20, "redirect_ms": 0, "transfer_size": 1000,
                "encoded_body_size": 800, "decoded_body_size": 2000},
            "lcp": {"time_ms": 1200, "element": "img#hero", "url": "http://a/hero.jpg", "size": 50000,
                "breakdown": {"ttfb_ms": 50, "load_delay_ms": 200, "load_duration_ms": 800, "render_delay_ms": 150},
                "discovery": {"lazy_loaded": true, "fetch_priority": "auto"}},
            "inp": {"duration_ms": 340, "name": "click", "target": "button#buy",
                "input_delay_ms": 20, "processing_ms": 280, "presentation_delay_ms": 40},
            "cls": {"shifts": []},
            "render_blocking": [],
            "long_scripts": [],
            "slowest_resources": [],
            "dom_size": {"nodes": 1820, "max_depth": 35, "widest_element": "ul#feed", "max_children": 90},
            "images": [{"element": "img#banner", "url": "http://a/b.jpg", "rendered_px": [200, 100],
                "natural_px": [2000, 1000], "oversized": true, "missing_dimensions": true}],
            "third_parties": [{"origin": "https://cdn.example.com", "requests": 4, "transfer_size": 120000, "total_duration_ms": 410}],
            "totals": {"images": 1, "render_blocking": 0, "blocked_until_ms": 0},
            "lcp_supported": true,
            "inp_supported": true
        });
        let insights = annotate(page);
        assert!(insights.get("inp_supported").is_none(), "{insights}");
        assert_eq!(
            insights["third_parties"][0]["origin"],
            "https://cdn.example.com"
        );
        let findings = insights["findings"].clone();
        assert_eq!(
            findings,
            json!([
                "LCP image (img#hero) has loading=\"lazy\", which delays its discovery",
                "INP is 340 ms (needs improvement, over 200) on click (button#buy), mostly its processing (280 ms)",
                "DOM has 1820 nodes (max depth 35, widest element ul#feed with 90 children)",
                "1 image(s) are oversized or lack width/height attributes (first: img#banner)"
            ])
        );
    }

    /// #396: the findings say how many requests block the render and how
    /// many images lack a size, and until when, not how many are listed.
    #[test]
    fn findings_count_what_the_lists_leave_out() {
        // Given a page with 8 blocking requests and 7 unsized images, whose
        // lists hold 5 of each
        let request =
            json!({"url": "http://a/s.css", "type": "link", "duration_ms": 9, "end_ms": 20});
        let image = json!({"element": "img", "oversized": false, "missing_dimensions": true});
        let found = json!({"cls": {"shifts": []}, "render_blocking": vec![request; 5], "images": vec![image; 5],
            "totals": {"images": 7, "render_blocking": 8, "blocked_until_ms": 31.5}});
        // When it is annotated
        let insights = annotate(found);
        // Then the findings give the page's numbers
        assert_eq!(
            insights["findings"],
            json!([
                "8 render-blocking request(s) delayed the first render until 31.5 ms",
                "7 image(s) are oversized or lack width/height attributes (first: img)"
            ])
        );
        // And the counts are no section of the reply
        assert!(insights.get("totals").is_none(), "{insights}");
        // And the snippet counts before it cuts the lists
        for counted in [
            "images: allImages.length",
            "render_blocking: allBlocking.length",
        ] {
            assert!(SNIPPET.contains(counted), "{counted}");
        }
    }

    /// #152: the snippet reports the longest frames with the parts the
    /// browser gives, leaving a missing one out, never 0.
    #[test]
    fn long_frames_leave_missing_parts_out() {
        // Given the snippet
        for part in [
            "long_frames: longFrames",
            "if ('styleDuration' in f)",
            "if ('forcedStyleDuration' in f) frame.forced_style_ms",
            "if (f.renderStart > 0) frame.render_ms",
            "if ('blockingDuration' in f) frame.blocking_ms",
            "'forcedStyleAndLayoutDuration' in s ? { forced_style_and_layout_ms",
        ] {
            // Then each optional part is added only when reported
            assert!(SNIPPET.contains(part), "{part}");
        }
        // And a frame without Chrome 157's parts is judged on style and
        // layout together
        let older =
            json!([{"at_ms": 900, "duration_ms": 80, "script_ms": 20, "style_and_layout_ms": 45}]);
        assert_eq!(
            style_frame_finding(&older).as_deref(),
            Some("a 80 ms frame at 900 ms spent 45 ms on style and layout")
        );
    }

    /// #152: a frame of 50 ms or more whose style and forced style take
    /// half of it or more is a finding; below either threshold it is not.
    #[test]
    fn style_heavy_frames_are_a_finding_at_the_threshold() {
        let frames = |duration: f64, style: f64| {
            json!({"long_frames": [{"at_ms": 1200, "duration_ms": duration, "script_ms": 10,
                "style_and_layout_ms": duration - 5.0, "style_ms": style - 5.0, "layout_ms": 5,
                "forced_style_ms": 5}]})
        };
        // Given a 50 ms frame with 25 ms of style and forced style
        let mut insights = frames(50.0, 25.0);
        // When the insights get no forced reflows (Firefox)
        add_forced_reflows(&mut insights, Err("no trace".into()));
        // Then the frame is a finding
        assert_eq!(
            insights["findings"],
            json!(["a 50.0 ms frame at 1200 ms spent 25 ms on style and layout"])
        );
        // And not below 50 ms, nor below half the frame
        for (duration, style) in [(49.0, 30.0), (60.0, 29.0)] {
            let mut quiet = frames(duration, style);
            add_forced_reflows(&mut quiet, Err("no trace".into()));
            assert!(quiet.get("findings").is_none(), "{quiet}");
        }
        // And without long frames (Firefox) there is none
        let mut none = json!({"long_frames": null});
        add_forced_reflows(&mut none, Err("no trace".into()));
        assert!(none.get("findings").is_none(), "{none}");
    }

    /// #152: with forced reflows from the trace the style-heavy frame is
    /// not a finding (it would repeat theirs); with none it is.
    #[test]
    fn style_heavy_frames_defer_to_forced_reflows() {
        let frame = json!({"long_frames": [{"at_ms": 300, "duration_ms": 120, "script_ms": 30,
            "style_and_layout_ms": 90}]});
        // Given forced reflows found in the trace
        let mut traced = frame.clone();
        let reflows = json!({"count": 3, "total_ms": 12.0, "top_call_sites": []});
        add_forced_reflows(&mut traced, Ok(reflows));
        // Then the frame is no finding
        assert!(traced.get("findings").is_none(), "{traced}");
        // And with an empty forced reflow list it is
        let mut empty = frame;
        let reflows = json!({"count": 0, "total_ms": 0.0, "top_call_sites": []});
        add_forced_reflows(&mut empty, Ok(reflows));
        assert_eq!(
            empty["findings"],
            json!(["a 120 ms frame at 300 ms spent 90 ms on style and layout"])
        );
    }
}
