//! `get_css_styles` (ISSUE-59): why an element looks the way it does. The
//! CSS rules that match it in cascade order (selector, stylesheet, 0-based
//! line and column in it, the at-rules around it, each declaration marked
//! `!important`, invalid or overridden), its pseudo-elements, optionally
//! what it inherits, and the computed values of what is declared. Chrome
//! reads them with its `CSS` domain, Firefox with its inspector (RDP); both
//! are turned into the same [`CssStyles`], whose overridden declarations
//! are worked out here (neither browser marks them).

use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::util::js::{COMPOSED, NATIVE, native};
use rust_mcp_sdk::{
    macros,
    schema::{CallToolError, CallToolRequestParams, CallToolResult},
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use tokio::sync::OwnedMutexGuard;

/// Rules listed by default (matched, pseudo-element and inherited ones).
pub(crate) const DEFAULT_MAX_RULES: usize = 30;

/// Most rules a call may ask for.
const MAX_RULES_LIMIT: usize = 200;

/// Longest value of a declaration or computed property (characters).
const VALUE_MAX_CHARS: usize = 300;

/// One declaration of a rule.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Declaration {
    pub(crate) name: String,
    pub(crate) value: String,
    pub(crate) important: bool,
    /// The browser could not parse it (an unknown property or value).
    pub(crate) invalid: bool,
    /// A declaration of higher priority sets the same property.
    pub(crate) overridden: bool,
}

/// One rule that applies to the element (or its `style` attribute).
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct CssRule {
    /// The selector, or `element.style` for the `style` attribute.
    pub(crate) selector: String,
    /// `author`, `user-agent`, `inline-style` (the `style` attribute)...
    pub(crate) origin: String,
    /// The stylesheet's URL (the page's for an inline `<style>`).
    pub(crate) stylesheet: Option<String>,
    /// 0-based, where it is written in its stylesheet (for an inline
    /// `<style>`, in its text); none for a rule written nowhere (#336).
    pub(crate) line: Option<u32>,
    pub(crate) column: Option<u32>,
    /// The at-rules around it (`@media (min-width: 100px)`...).
    pub(crate) at_rules: Vec<String>,
    pub(crate) declarations: Vec<Declaration>,
}

/// What `get_css_styles` answers, the same on both browsers.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct CssStyles {
    /// The element (`p#inner.box`).
    pub(crate) element: String,
    /// Highest priority first: the `style` attribute, then the rules.
    pub(crate) matched: Vec<CssRule>,
    /// By pseudo-element (`::before`...), highest priority first.
    pub(crate) pseudo_elements: Vec<(String, Vec<CssRule>)>,
    /// By ancestor, the nearest first, with its distance (the parent is
    /// 1): an ancestor without rules is left out, and the others keep
    /// theirs (#361: they were numbered by their place in this list).
    pub(crate) inherited: Vec<(usize, Vec<CssRule>)>,
    /// Computed values, by property.
    pub(crate) computed: BTreeMap<String, String>,
    /// The longhands each shorthand declared or asked for sets, as the
    /// page's browser expands it ([`longhands_lookup`]): `margin` sets
    /// `margin-top`..., `font` sets `line-height`. A property not listed
    /// sets only itself.
    pub(crate) longhands: BTreeMap<String, Vec<String>>,
}

impl CssStyles {
    /// Marks each declaration a higher-priority one of the same property
    /// beats (rules are in priority order; `!important` beats the rest).
    pub(crate) fn mark_overridden(&mut self) {
        mark_overridden(&mut self.matched);
        for (_, rules) in &mut self.pseudo_elements {
            mark_overridden(rules);
        }
    }

    /// Keeps the declarations of `properties` (all when empty) and the
    /// computed values of what is declared (or of `properties`); drops
    /// user-agent rules unless asked; at most `max_rules` rules. How many
    /// rules were left out.
    pub(crate) fn select(&mut self, args: &GetCssStylesTool) -> usize {
        if args.include_inherited != Some(true) {
            self.inherited.clear();
        }
        let wanted: Vec<String> = args
            .properties
            .iter()
            .flatten()
            .map(|p| p.trim().to_ascii_lowercase())
            .collect();
        let keep_ua = args.include_user_agent == Some(true);
        let longhands = self.longhands.clone();
        let keep = |rule: &mut CssRule| {
            if !wanted.is_empty() {
                rule.declarations
                    .retain(|d| wanted.iter().any(|w| related(&longhands, &d.name, w)));
            }
            (keep_ua || rule.origin != "user-agent") && !rule.declarations.is_empty()
        };
        self.matched.retain_mut(keep);
        for rules in self
            .pseudo_elements
            .iter_mut()
            .map(|(_, r)| r)
            .chain(self.inherited.iter_mut().map(|(_, r)| r))
        {
            rules.retain_mut(keep);
        }
        self.keep_computed(&wanted);
        self.keep_at_most(args.max_rules())
    }

    /// Keeps the computed values of `wanted`, else of what is declared.
    fn keep_computed(&mut self, wanted: &[String]) {
        let declared: Vec<String> = match wanted.is_empty() {
            false => wanted.to_vec(),
            true => self
                .matched
                .iter()
                .chain(self.inherited.iter().flat_map(|(_, r)| r))
                .flat_map(|rule| {
                    rule.declarations
                        .iter()
                        .map(|d| d.name.to_ascii_lowercase())
                })
                .collect(),
        };
        // A property computed itself is kept alone; a shorthand (never
        // computed: `margin`) brings its longhands (`margin-top`...).
        let names: Vec<&String> = self.computed.keys().collect();
        let kept: std::collections::HashSet<String> = declared
            .iter()
            .flat_map(|d| match self.computed.contains_key(d) {
                true => vec![d.clone()],
                false => names
                    .iter()
                    .filter(|n| related(&self.longhands, n, d))
                    .map(|n| (*n).clone())
                    .collect(),
            })
            .collect();
        self.computed.retain(|name, _| kept.contains(name));
    }

    /// The properties whose longhands the page is asked for
    /// ([`longhands_lookup`]): those declared for the element, its
    /// pseudo-elements and ancestors, and those `args` asks for, without
    /// custom properties (which set only themselves).
    pub(crate) fn to_expand(&self, args: &GetCssStylesTool) -> Vec<String> {
        let rules = self
            .matched
            .iter()
            .chain(self.pseudo_elements.iter().flat_map(|(_, r)| r))
            .chain(self.inherited.iter().flat_map(|(_, r)| r));
        let declared = rules.flat_map(|r| r.declarations.iter().map(|d| d.name.as_str()));
        let wanted = args.properties.iter().flatten().map(|p| p.trim());
        let names: std::collections::BTreeSet<String> = declared
            .chain(wanted)
            .map(str::to_ascii_lowercase)
            .filter(|n| !n.is_empty() && !n.starts_with("--"))
            .collect();
        names.into_iter().collect()
    }

    /// Keeps the first `max` rules (matched, then pseudo-elements', then
    /// ancestors'); how many were left out.
    fn keep_at_most(&mut self, max: usize) -> usize {
        let mut room = max;
        let mut left_out = 0;
        let mut take = |rules: &mut Vec<CssRule>| {
            let kept = rules.len().min(room);
            left_out += rules.len() - kept;
            rules.truncate(kept);
            room -= kept;
        };
        take(&mut self.matched);
        for (_, rules) in &mut self.pseudo_elements {
            take(rules);
        }
        for (_, rules) in &mut self.inherited {
            take(rules);
        }
        self.pseudo_elements.retain(|(_, rules)| !rules.is_empty());
        self.inherited.retain(|(_, rules)| !rules.is_empty());
        left_out
    }

    /// Each pair of properties declared for the element that set a
    /// longhand in common ([`related`]): a shorthand and one of its
    /// longhands (`margin` and `margin-top`, `font` and `line-height`), or
    /// two shorthands that overlap; the one setting more first. The
    /// `overridden` mark compares the declarations of one property only
    /// ([`mark_overridden`]): which of such a pair applies is the browser's
    /// to say, and the reply points to `computed` (#308's family: a
    /// `margin: 0` of higher priority left a `margin-top: 40px` unmarked;
    /// #318: the pairs were told by their names, which missed `gap` and
    /// `row-gap`).
    fn uncompared(&self) -> Vec<(String, String)> {
        let mut declared: Vec<String> = Vec::new();
        let valid = self.matched.iter().flat_map(|rule| &rule.declarations);
        for d in valid.filter(|d| !d.invalid && !d.name.starts_with("--")) {
            let name = d.name.to_ascii_lowercase();
            if !declared.contains(&name) {
                declared.push(name);
            }
        }
        let width = |name: &String| self.longhands.get(name).map_or(1, Vec::len);
        let mut pairs = Vec::new();
        for (i, first) in declared.iter().enumerate() {
            for second in &declared[i + 1..] {
                if related(&self.longhands, first, second) {
                    pairs.push(match width(second) > width(first) {
                        true => (second.clone(), first.clone()),
                        false => (first.clone(), second.clone()),
                    });
                }
            }
        }
        pairs
    }

    /// The JSON of the reply.
    pub(crate) fn to_json(&self) -> Value {
        let rules = |rules: &[CssRule]| Value::Array(rules.iter().map(CssRule::to_json).collect());
        let mut out = json!({"element": self.element, "matched": rules(&self.matched)});
        if !self.pseudo_elements.is_empty() {
            let pseudo: Vec<Value> = self
                .pseudo_elements
                .iter()
                .map(|(pseudo, list)| json!({"pseudo": pseudo, "rules": rules(list)}))
                .collect();
            out["pseudo_elements"] = json!(pseudo);
        }
        if !self.inherited.is_empty() {
            let inherited: Vec<Value> = self
                .inherited
                .iter()
                .map(|(distance, list)| json!({"distance": distance, "rules": rules(list)}))
                .collect();
            out["inherited"] = json!(inherited);
        }
        if !self.computed.is_empty() {
            out["computed"] = json!(self.computed);
        }
        out
    }

    /// `get_css_styles`' reply, with a note when rules were left out.
    pub(crate) fn reply(&self, left_out: usize) -> CallToolResult {
        let first = format!(
            "Styles of {}: {} matched rule(s), highest priority first.",
            self.element,
            self.matched.len()
        );
        let body = serde_json::to_string_pretty(&self.to_json()).unwrap_or_default();
        let mut text = format!("{first}\n{body}");
        let pairs = self.uncompared();
        if !pairs.is_empty() {
            let mut named: Vec<String> = pairs
                .iter()
                .take(MAX_PAIRS_NAMED)
                .map(|(a, b)| format!("'{a}' and '{b}'"))
                .collect();
            if pairs.len() > MAX_PAIRS_NAMED {
                named.push(format!("{} more pair(s)", pairs.len() - MAX_PAIRS_NAMED));
            }
            text.push_str(&format!(
                "\nNote: `overridden` compares the declarations of one property: {} are not compared with each other; `computed` says which applies.",
                named.join(", ")
            ));
        }
        if left_out > 0 {
            text.push_str(&format!(
                "\nNote: {left_out} more rule(s) left out: raise max_rules, or ask for some properties."
            ));
        }
        CallToolResult::text_content(vec![text.into()])
    }
}

impl CssRule {
    fn to_json(&self) -> Value {
        let mut out = json!({"selector": self.selector, "origin": self.origin});
        if let Some(sheet) = &self.stylesheet {
            out["stylesheet"] = json!(sheet);
        }
        if let Some(line) = self.line {
            out["line_number"] = json!(line);
        }
        if let Some(column) = self.column {
            out["column_number"] = json!(column);
        }
        if !self.at_rules.is_empty() {
            out["at_rules"] = json!(self.at_rules);
        }
        let declarations: Vec<Value> = self
            .declarations
            .iter()
            .map(|d| {
                let mut out = json!({"name": d.name, "value": d.value});
                for (flag, on) in [
                    ("important", d.important),
                    ("invalid", d.invalid),
                    ("overridden", d.overridden),
                ] {
                    if on {
                        out[flag] = json!(true);
                    }
                }
                out
            })
            .collect();
        out["declarations"] = json!(declarations);
        out
    }
}

/// Whether properties `a` and `b` are the same, or set a longhand in
/// common as `longhands` says (a shorthand and one of its longhands,
/// `margin` and `margin-top`; two shorthands that overlap, `border` and
/// `border-color`). A property `longhands` does not list sets itself.
fn related(longhands: &BTreeMap<String, Vec<String>>, a: &str, b: &str) -> bool {
    let (a, b) = (a.to_ascii_lowercase(), b.to_ascii_lowercase());
    let sets = |name: &String| {
        longhands
            .get(name)
            .cloned()
            .unwrap_or_else(|| vec![name.clone()])
    };
    let theirs = sets(&b);
    a == b || sets(&a).iter().any(|l| theirs.contains(l))
}

/// Most pairs the note of properties not compared names.
const MAX_PAIRS_NAMED: usize = 5;

/// The page's own expansion of each of `names` (CSS property names):
/// answers a JSON object giving, for each that sets other properties than
/// itself (a shorthand, or an alias such as `word-wrap`), the longhands it
/// sets. Each is set to `initial`, which every property takes, in the
/// style of an element of no document. The browser is the table: a list
/// of shorthands kept here would differ from it (#318).
pub(crate) fn longhands_lookup(names: &[String]) -> String {
    let names = serde_json::to_string(names).unwrap_or_else(|_| "[]".into());
    format!(
        "(() => {{ {NATIVE} const style = native(document, 'createElementNS')('http://www.w3.org/1999/xhtml', 'div').style; \
         const out = {{}}; for (const name of {names}) {{ style.cssText = ''; style.setProperty(name, 'initial'); \
           const set = []; for (let i = 0; i < style.length; i++) set.push(style.item(i)); \
           if (set.length && !(set.length === 1 && set[0] === name)) out[name] = set; }} \
         return JSON.stringify(out); }})()"
    )
}

/// The longhands [`longhands_lookup`] answered (its JSON text); none from
/// an answer that is not one.
pub(crate) fn read_longhands(answer: &Value) -> BTreeMap<String, Vec<String>> {
    let parsed = answer
        .as_str()
        .and_then(|text| serde_json::from_str::<BTreeMap<String, Vec<String>>>(text).ok());
    parsed.unwrap_or_default()
}

/// Where a declaration ranks in the cascade, the lowest first: whether it
/// is normal, then (for an `!important` one) its rule's origin and layer
/// ([`important_ranks`]), then its rule's place in the list, then its own
/// in the rule (a later one first).
type Rank = (bool, (u8, usize), usize, std::cmp::Reverse<usize>);

/// Marks, in `rules` (highest priority first for normal declarations),
/// each valid declaration another one of the same property beats: an
/// `!important` one in the order [`important_ranks`] gives, else the first
/// rule's, and in a rule the later declaration.
fn mark_overridden(rules: &mut [CssRule]) {
    let important = important_ranks(rules);
    let mut winners: HashMap<String, (Rank, usize, usize)> = HashMap::new();
    for (r, rule) in rules.iter().enumerate() {
        for (d, declaration) in rule
            .declarations
            .iter()
            .enumerate()
            .filter(|(_, d)| !d.invalid)
        {
            let name = declaration.name.to_ascii_lowercase();
            let layer = if declaration.important {
                important[r]
            } else {
                (0, 0)
            };
            let rank = (!declaration.important, layer, r, std::cmp::Reverse(d));
            if winners.get(&name).is_none_or(|won| rank < won.0) {
                winners.insert(name, (rank, r, d));
            }
        }
    }
    for (r, rule) in rules.iter_mut().enumerate() {
        for (d, declaration) in rule.declarations.iter_mut().enumerate() {
            let won = winners.get(&declaration.name.to_ascii_lowercase());
            declaration.overridden =
                !declaration.invalid && won.is_some_and(|w| (w.1, w.2) != (r, d));
        }
    }
}

/// How each of `rules` (in the order of normal declarations: the style
/// attribute, the unlayered rules, the layers from the last declared, the
/// browser's) ranks for its `!important` declarations, the lowest first:
/// the browser's, the style attribute's, then the layers the other way
/// round (an earlier layer beats a later one) and the unlayered rules last
/// (#308: CSS Cascade 5; the applied declaration of an earlier layer was
/// marked overridden).
fn important_ranks(rules: &[CssRule]) -> Vec<(u8, usize)> {
    let layer = |rule: &CssRule| -> String {
        let layers = rule.at_rules.iter().filter(|a| a.starts_with("@layer"));
        layers.map(String::as_str).collect::<Vec<_>>().join(" ")
    };
    let mut layers: Vec<String> = Vec::new();
    for rule in rules {
        let named = layer(rule);
        if !named.is_empty() && !layers.contains(&named) {
            layers.push(named);
        }
    }
    let rank = |rule: &CssRule| match rule.origin.as_str() {
        "user-agent" => (0, 0),
        "inline-style" => (1, 0),
        _ => {
            let named = layer(rule);
            let at = layers.iter().position(|l| *l == named);
            (2, at.map_or(layers.len(), |at| layers.len() - 1 - at))
        }
    };
    rules.iter().map(rank).collect()
}

/// `value` within [`VALUE_MAX_CHARS`].
fn bounded(value: &str) -> String {
    crate::util::text::capped(value, VALUE_MAX_CHARS)
}

/// The stylesheets of a Chrome page, by id, as `CSS.styleSheetAdded`
/// announces them.
#[derive(Debug, Default)]
pub(crate) struct ChromeSheets {
    /// The URL of each sheet.
    pub(crate) urls: HashMap<String, String>,
    /// The sheets whose rules Chrome places in a text of its own rather
    /// than their source: a constructed sheet (its rules serialized), and
    /// an inline `<style>` the page changed through the CSSOM (its text
    /// with the change made in it), whose rules then have no position
    /// (#336, `sheet_matrix.py`). A `<link>`ed sheet keeps its source,
    /// and Chrome gives no range to the rules the page added or changed.
    pub(crate) unsourced: HashSet<String>,
}

/// The styles of a Chrome `CSS.getMatchedStylesForNode` reply (`matched`)
/// and `CSS.getComputedStyleForNode` reply (`computed`), the stylesheets
/// from `CSS.styleSheetAdded` (`sheets`).
pub(crate) fn from_chrome(
    element: &str,
    matched: &Value,
    computed: &Value,
    sheets: &ChromeSheets,
) -> CssStyles {
    let inherited = matched["inherited"].as_array().into_iter().flatten();
    CssStyles {
        element: element.to_string(),
        matched: chrome_rules(matched, sheets),
        pseudo_elements: chrome_pseudo_elements(matched, sheets),
        // Chrome lists every ancestor, from the parent, with rules or not.
        inherited: inherited
            .enumerate()
            .map(|(i, holder)| (i + 1, chrome_rules(holder, sheets)))
            .collect(),
        computed: chrome_computed(computed),
        longhands: BTreeMap::new(),
    }
}

/// The rules of `holder` (the element, or an ancestor), highest priority
/// first: its `style` attribute, then its matched rules from the last
/// (Chrome lists them by ascending priority).
fn chrome_rules(holder: &Value, sheets: &ChromeSheets) -> Vec<CssRule> {
    let inline = holder.get("inlineStyle").and_then(chrome_inline);
    let matches = holder["matchedCSSRules"].as_array().into_iter().flatten();
    let matched = matches
        .rev()
        .filter_map(|m| chrome_rule(&m["rule"], sheets));
    inline.into_iter().chain(matched).collect()
}

/// The rules of each pseudo-element (`::before`...), highest priority first.
fn chrome_pseudo_elements(matched: &Value, sheets: &ChromeSheets) -> Vec<(String, Vec<CssRule>)> {
    let pseudo = matched["pseudoElements"].as_array().into_iter().flatten();
    pseudo
        .map(|p| {
            let name = format!("::{}", p["pseudoType"].as_str().unwrap_or_default());
            let matches = p["matches"].as_array().into_iter().flatten().rev();
            let rules = matches.filter_map(|m| chrome_rule(&m["rule"], sheets));
            (name, rules.collect())
        })
        .collect()
}

/// The values of a `CSS.getComputedStyleForNode` reply, by property.
fn chrome_computed(computed: &Value) -> BTreeMap<String, String> {
    let properties = computed["computedStyle"].as_array().into_iter().flatten();
    properties
        .filter_map(|p| {
            Some((
                p["name"].as_str()?.to_string(),
                bounded(p["value"].as_str()?),
            ))
        })
        .collect()
}

/// The `style` attribute's declarations (a Chrome `inlineStyle`), if any.
fn chrome_inline(style: &Value) -> Option<CssRule> {
    let declarations = chrome_declarations(style);
    (!declarations.is_empty()).then(|| CssRule {
        selector: "element.style".into(),
        origin: "inline-style".into(),
        declarations,
        ..Default::default()
    })
}

/// A Chrome `CSSRule`.
fn chrome_rule(rule: &Value, sheets: &ChromeSheets) -> Option<CssRule> {
    let selector = rule["selectorList"]["text"].as_str()?.to_string();
    let id = rule["styleSheetId"].as_str();
    let sourced = id.is_none_or(|id| !sheets.unsourced.contains(id));
    let range = &rule["selectorList"]["selectors"][0]["range"];
    let number = |key: &str| {
        let at = range[key].as_u64().filter(|_| sourced);
        at.and_then(|n| u32::try_from(n).ok())
    };
    let origin = match rule["origin"].as_str().unwrap_or_default() {
        "regular" => "author",
        other => other,
    };
    let mut at_rules = Vec::new();
    for (key, name) in [
        ("layers", "@layer"),
        ("supports", "@supports"),
        ("media", "@media"),
        ("containerQueries", "@container"),
    ] {
        let texts = rule[key].as_array().into_iter().flatten();
        // A container query keeps its container's name (ISSUE-86).
        at_rules.extend(texts.filter_map(|at| {
            let text = at["text"].as_str()?;
            Some(match at["name"].as_str().filter(|n| !n.is_empty()) {
                Some(container) => format!("{name} {container} {text}"),
                None => format!("{name} {text}"),
            })
        }));
    }
    let sheet = id.and_then(|id| sheets.urls.get(id)).cloned();
    Some(CssRule {
        selector,
        origin: origin.to_string(),
        stylesheet: sheet,
        line: number("startLine"),
        column: number("startColumn"),
        at_rules,
        declarations: chrome_declarations(&rule["style"]),
    })
}

/// A Chrome `CSSStyle`'s declared properties: those with a place in the
/// source (the others are longhands Chrome expanded), or all of a style
/// without source (a user-agent rule).
fn chrome_declarations(style: &Value) -> Vec<Declaration> {
    let properties: Vec<&Value> = style["cssProperties"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["disabled"].as_bool() != Some(true))
        .collect();
    let sourced = properties.iter().any(|p| p.get("range").is_some());
    properties
        .into_iter()
        .filter(|p| !sourced || p.get("range").is_some())
        .filter_map(|p| {
            let important = p["important"].as_bool() == Some(true);
            let value = p["value"].as_str()?;
            let value = value
                .strip_suffix("!important")
                .map_or(value, str::trim_end);
            Some(Declaration {
                name: p["name"].as_str()?.to_string(),
                value: bounded(value),
                important,
                invalid: p["parsedOk"].as_bool() == Some(false),
                overridden: false,
            })
        })
        .collect()
}

/// Where the rules of a Firefox page come from: the page's URL (an inline
/// `<style>`'s sheet), and the URLs of the other sheets by their
/// `parentStyleSheet` id (see [`firefox_sheet_rules`], ISSUE-86).
#[derive(Debug, Default)]
pub(crate) struct Sheets {
    pub(crate) page: String,
    pub(crate) by_id: HashMap<String, String>,
}

/// The element of a Firefox page style `getApplied` reply.
#[derive(Debug, Default)]
pub(crate) struct Inspected {
    /// `p#inner.box`.
    pub(crate) label: String,
    /// The inspector's actors of its ancestor elements, the parent first:
    /// `getApplied` names an ancestor by its actor, and lists none
    /// without rules.
    pub(crate) ancestors: Vec<String>,
}

/// The styles of a Firefox page style `getApplied` reply (`applied`) and
/// `getComputed` reply (`computed`), its rules' sheets named from `sheets`.
pub(crate) fn from_firefox(
    element: &Inspected,
    applied: &Value,
    computed: &Value,
    sheets: &Sheets,
) -> CssStyles {
    let mut styles = CssStyles {
        element: element.label.clone(),
        ..Default::default()
    };
    // One the chain does not hold comes after those listed before it.
    let distance_of = |actor: &str, listed: &[(usize, Vec<CssRule>)]| {
        let place = element.ancestors.iter().position(|a| a == actor);
        place.map_or_else(|| listed.last().map_or(1, |(d, _)| d + 1), |i| i + 1)
    };
    let mut ancestors: Vec<String> = Vec::new();
    for entry in applied["entries"].as_array().into_iter().flatten() {
        let Some(rule) = firefox_rule(&entry["rule"], sheets) else {
            continue;
        };
        let pseudo = entry["pseudoElement"].as_str().unwrap_or_default();
        if let Some(ancestor) = entry["inherited"].as_str() {
            match ancestors.iter().position(|a| a == ancestor) {
                Some(at) => styles.inherited[at].1.push(rule),
                None => {
                    ancestors.push(ancestor.to_string());
                    let distance = distance_of(ancestor, &styles.inherited);
                    styles.inherited.push((distance, vec![rule]));
                }
            }
        } else if !pseudo.is_empty() {
            match styles
                .pseudo_elements
                .iter_mut()
                .find(|(name, _)| name == pseudo)
            {
                Some((_, rules)) => rules.push(rule),
                None => styles
                    .pseudo_elements
                    .push((pseudo.to_string(), vec![rule])),
            }
        } else {
            styles.matched.push(rule);
        }
    }
    styles.computed = computed["computed"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(name, p)| Some((name.clone(), bounded(p["value"].as_str()?))))
        .collect();
    styles
}

/// The rule of a Firefox `getApplied` entry (type 100: the `style`
/// attribute); its 1-based line and column made 0-based, its sheet's URL
/// from `sheets`; `None` for one in `@starting-style`.
fn firefox_rule(rule: &Value, sheets: &Sheets) -> Option<CssRule> {
    // A rule in `@starting-style` styles the element only as it first
    // appears: Chrome does not count it as matching (#240).
    let mut ancestors = rule["ancestorData"].as_array().into_iter().flatten();
    if ancestors.any(|at| at["type"] == "starting-style") {
        return None;
    }
    let declarations = firefox_declarations(rule)?;
    // A rule the page added through the CSSOM has the position of where
    // its own text was parsed: Firefox does not say which rules of a sheet
    // the page changed are still those of its source, but says the sheet
    // was changed (its rules' text cannot be set), as a constructed one
    // (#336, `sheet_matrix.py`).
    let sourced = rule["traits"]["canSetRuleText"].as_bool() != Some(false);
    let number = |key: &str| {
        let at = rule[key].as_u64().filter(|_| sourced);
        at.and_then(|n| u32::try_from(n).ok())
            .map(|n| n.saturating_sub(1))
    };
    let element_style = rule["type"].as_u64() == Some(100);
    let origin = match (element_style, rule["origin"].as_str()) {
        (true, _) => "inline-style",
        (false, Some("user-agent")) => "user-agent",
        (false, _) => "author",
    };
    let selectors: Vec<&str> = rule["selectors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    Some(CssRule {
        selector: match element_style {
            true => "element.style".into(),
            false => selectors.join(", "),
        },
        origin: origin.to_string(),
        stylesheet: match origin {
            "inline-style" => None,
            "user-agent" => rule["href"].as_str().map(str::to_string),
            _ => Some(firefox_sheet_url(rule, sheets)),
        },
        line: number("line"),
        column: number("column"),
        at_rules: firefox_at_rules(rule),
        declarations,
    })
}

/// A Firefox rule's declarations (`!important` from its `priority`).
fn firefox_declarations(rule: &Value) -> Option<Vec<Declaration>> {
    let declarations = rule["declarations"].as_array()?.iter();
    let read = declarations.filter_map(|d| {
        Some(Declaration {
            name: d["name"].as_str()?.to_string(),
            value: bounded(d["value"].as_str()?),
            important: d["priority"].as_str() == Some("important"),
            invalid: d["isValid"].as_bool() == Some(false),
            overridden: false,
        })
    });
    Some(read.collect())
}

/// The URL of the sheet of an author rule: Firefox 159 names it only by
/// `parentStyleSheet`, found in `sheets` (ISSUE-86); an older `href`; else
/// the page's (an inline `<style>`, or a sheet the page did not find).
fn firefox_sheet_url(rule: &Value, sheets: &Sheets) -> String {
    let found = rule["parentStyleSheet"].as_str();
    let found = found.and_then(|id| sheets.by_id.get(id));
    let named = found.map(String::as_str).or(rule["href"].as_str());
    named.unwrap_or(&sheets.page).to_string()
}

/// The kinds of at-rule `at_rules` names, in Chrome's order (its
/// `CSSRule`'s `layers`, `supports`, `media`, `containerQueries`).
const AT_RULE_ORDER: [&str; 4] = ["@layer", "@supports", "@media", "@container"];

/// A Firefox rule's at-rules, as Chrome names them and in its order (#240),
/// from its `ancestorData` (see [`firefox_at_rule`]).
fn firefox_at_rules(rule: &Value) -> Vec<String> {
    let ancestors = rule["ancestorData"].as_array().into_iter().flatten();
    let mut at_rules: Vec<String> = ancestors.filter_map(firefox_at_rule).collect();
    let rank = |at: &String| {
        let kind = at.split(' ').next().unwrap_or_default();
        AT_RULE_ORDER.iter().position(|known| *known == kind)
    };
    at_rules.sort_by_key(rank);
    at_rules
}

/// One `ancestorData` item as Chrome names it: `@media` and `@layer` from
/// its `value`, `@supports` from its `conditionText`, `@container` with
/// its container's name and query from its `conditions` (ISSUE-86), an
/// `@import`'s media as `@media` (its layer comes as an item of its own);
/// `None` for the kinds Chrome does not name (`@scope`, nesting parents).
fn firefox_at_rule(at: &Value) -> Option<String> {
    let value = |key: &str| at[key].as_str().unwrap_or_default();
    let text = match at["type"].as_str()? {
        "media" => format!("@media {}", value("value")),
        "layer" => format!("@layer {}", value("value")),
        "supports" => format!("@supports {}", value("conditionText")),
        "container" => format!(
            "@container {}",
            container_conditions(at["conditions"].as_array()?)
        ),
        "import" => format!("@media {}", import_media(value("value"))?),
        _ => return None,
    };
    Some(text.trim_end().to_string())
}

/// The media of an `@import` in Firefox's `value` (`supports(...) media`,
/// either part optional), `None` without one.
fn import_media(value: &str) -> Option<&str> {
    let media = match value.strip_prefix("supports(") {
        Some(rest) => {
            let mut depth = 1usize;
            let end = rest.char_indices().find_map(|(at, c)| {
                match c {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    _ => {}
                }
                (depth == 0).then_some(at + c.len_utf8())
            })?;
            &rest[end..]
        }
        None => value,
    };
    Some(media.trim()).filter(|media| !media.is_empty())
}

/// `box (min-width: 100px)` from a Firefox container rule's `conditions`.
fn container_conditions(conditions: &[Value]) -> String {
    let each = conditions.iter().map(|c| {
        let name = c["containerName"].as_str().unwrap_or_default();
        let query = c["containerQuery"].as_str().unwrap_or_default();
        format!("{name} {query}").trim().to_string()
    });
    each.collect::<Vec<_>>().join(", ")
}

/// The author rules of one Firefox stylesheet a `getApplied` reply lists,
/// to find that sheet in the page.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SheetRules {
    /// The sheet's `parentStyleSheet` id.
    pub(crate) id: String,
    /// Each rule's selector, as the CSSOM's `selectorText`, and its
    /// declarations, as the CSSOM's `style.cssText`, each once.
    pub(crate) rules: Vec<(String, String)>,
}

/// The sheets the author rules of a `getApplied` reply come from, each
/// with every rule of it the reply lists, in the order of their first
/// rule (the highest priority first). Firefox 159 names a rule's sheet
/// only by an id of its stylesheet resources, which `get_css_styles`' own
/// target cannot list, so the page finds the sheet holding those rules
/// ([`sheet_lookup`]; ISSUE-86). #332: one rule of each sheet was looked
/// for, and a sheet sharing it with an earlier one took that one's URL.
pub(crate) fn firefox_sheet_rules(applied: &Value) -> Vec<SheetRules> {
    let mut sheets: Vec<SheetRules> = Vec::new();
    for entry in applied["entries"].as_array().into_iter().flatten() {
        let rule = &entry["rule"];
        let Some(id) = rule["parentStyleSheet"].as_str() else {
            continue;
        };
        let selectors = rule["selectors"].as_array().into_iter().flatten();
        let selectors: Vec<&str> = selectors.filter_map(Value::as_str).collect();
        let css_text = rule["cssText"].as_str();
        let (Some(css_text), false) = (css_text, selectors.is_empty()) else {
            continue;
        };
        if rule["origin"] == "user-agent" {
            continue;
        }
        let held = (selectors.join(", "), css_text.to_string());
        match sheets.iter_mut().find(|s| s.id == id) {
            Some(sheet) if sheet.rules.contains(&held) => {}
            Some(sheet) => sheet.rules.push(held),
            None => sheets.push(SheetRules {
                id: id.to_string(),
                rules: vec![held],
            }),
        }
    }
    sheets
}

/// Finds, in the page, the sheet of each of `sheets`: among the sheets of
/// each root a rule on the element `element` (a JavaScript expression) or
/// one it inherits from can be in, adopted ones and `@import`ed ones
/// included, one holding every rule of it (at any depth: grouping and
/// nested rules). Those roots are, lowest priority first, the open shadow
/// root (`:host`) and those of the slots (`::slotted`) of each ancestor,
/// then of the element, then the root it is in, that of each host over it
/// (`::part`) and the document (#413: only the root it is in and the
/// document were looked at, so a `:host` rule was the page's). An id is one
/// sheet, so a sheet goes to one id: an id that only one sheet left can
/// hold takes it first, then the others take, from the lowest priority up,
/// the first sheet left that holds their rules (of two sheets holding the
/// same rules, the later one's win: its id comes first in the reply). A
/// sheet the page cannot read (another origin) is named for the one id no
/// sheet holds when it is the only such sheet. Answers a JSON object of
/// URLs by id: the sheet's, or for one without a URL (an inline `<style>`,
/// a constructed sheet) the element's document's.
pub(crate) fn sheet_lookup(element: &str, sheets: &[SheetRules]) -> String {
    let wanted: Vec<Value> = sheets.iter().map(|s| json!([s.id, s.rules])).collect();
    let wanted = Value::Array(wanted).to_string();
    format!(
        "(() => {{ {NATIVE} const el = {element}; if (!el) return null; const doc = el.ownerDocument; {COMPOSED} \
         const roots = new Set(), chain = []; for (let node = el; node; node = flatParent(node)) chain.unshift(node); \
         for (const node of chain) {{ if (node.shadowRoot) roots.add(node.shadowRoot); \
           const slots = []; for (let slot = node.assignedSlot; slot; slot = slot.assignedSlot) slots.unshift(slot.getRootNode()); \
           for (const root of slots) roots.add(root); }} \
         const above = root => {{ const host = native(root, 'host'); return host && host.getRootNode(); }}; \
         for (let root = el.getRootNode(); root; root = above(root)) {{ roots.delete(root); roots.add(root); }} \
         const wanted = {wanted}, selectors = new Set(wanted.flatMap(([, rules]) => rules.map(([sel]) => sel))); \
         const keysOf = rules => {{ const keys = new Set(); const walk = (list, depth) => {{ for (const r of list) {{ \
           if (r.style && selectors.has(r.selectorText)) keys.add(r.selectorText + '\\n' + r.style.cssText); \
           if (depth < 8 && r.cssRules) walk(r.cssRules, depth + 1); }} }}; walk(rules, 0); return keys; }}; \
         const sheets = [], seen = new Set(); \
         const add = (sheet, depth) => {{ if (!sheet || seen.has(sheet)) return; seen.add(sheet); \
           let rules = null; try {{ rules = sheet.cssRules; }} catch (e) {{}} \
           if (rules && depth < 4) for (const r of rules) if (r.styleSheet) add(r.styleSheet, depth + 1); \
           sheets.push({{ sheet, keys: rules ? keysOf(rules) : null }}); }}; \
         for (const root of roots) for (const list of ['styleSheets', 'adoptedStyleSheets']) for (const s of native(root, list) || []) add(s, 0); \
         const holding = new Map(wanted.map(([id, rules]) => [id, sheets.filter(s => s.keys && rules.every(([sel, text]) => s.keys.has(sel + '\\n' + text)))])); \
         const out = {{}}, taken = new Set(); \
         const give = (id, s) => {{ out[id] = s.sheet.href || native(doc, 'URL'); taken.add(s); }}; \
         for (let given = true; given; ) {{ given = false; for (const [id] of wanted) {{ if (id in out) continue; \
           const left = holding.get(id).filter(s => !taken.has(s)); if (left.length === 1) {{ give(id, left[0]); given = true; }} }} }} \
         for (const [id] of wanted.slice().reverse()) {{ if (id in out) continue; \
           const all = holding.get(id), left = all.filter(s => !taken.has(s)); if (all.length) give(id, left[0] || all[0]); }} \
         const unread = sheets.filter(s => !s.keys && s.sheet.href), lost = wanted.filter(([id]) => !(id in out)); \
         if (unread.length === 1 && lost.length === 1) out[lost[0][0]] = unread[0].sheet.href; \
         return JSON.stringify(out); }})()"
    )
}

#[macros::mcp_tool(
    name = "get_css_styles",
    description = "Explains why an element looks as it does: the CSS rules matching it, highest priority first, each with its stylesheet location and its declarations marked important, invalid or overridden, then the computed values.",
    read_only_hint = true
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct GetCssStylesTool {
    /// Default: 'default'.
    pub instance_id: Option<String>,
    /// Default: the active tab.
    pub tab_id: Option<String>,
    /// The element (a snapshot ref or CSS).
    pub selector: String,
    /// Only these properties (e.g. ['color', 'margin']); a shorthand also matches its longhands.
    pub properties: Option<Vec<String>>,
    /// Also its ancestors' rules (what it inherits). Default: false.
    pub include_inherited: Option<bool>,
    /// The browser's own rules too. Default: false.
    pub include_user_agent: Option<bool>,
    /// Most rules listed, 1 to 200. Default: 30.
    pub max_rules: Option<u32>,
}

impl GetCssStylesTool {
    /// The rules to list at most.
    pub(crate) fn max_rules(&self) -> usize {
        self.max_rules
            .map_or(DEFAULT_MAX_RULES, |n| {
                usize::try_from(n).unwrap_or(MAX_RULES_LIMIT)
            })
            .clamp(1, MAX_RULES_LIMIT)
    }

    /// `get_css_styles` on a Chrome instance: the `CSS` domain, in the
    /// frame the selector names.
    pub async fn handle(
        params: CallToolRequestParams,
        handler: &crate::handler::McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let args: Self = crate::handler::parse_args(params)?;
        let (instance, tab) = (args.instance_id.clone(), args.tab_id.clone());
        let at = Some(args.selector.as_str());
        let target = crate::handler::resolve_target_at(handler, instance, tab, at).await?;
        let styles = chrome_styles(&target, &args.selector).await;
        let mut styles = styles.map_err(CallToolError::from_message)?;
        let longhands = chrome_longhands(&target, &styles.to_expand(&args)).await;
        styles.longhands = longhands.map_err(CallToolError::from_message)?;
        Ok(args.answer(styles))
    }

    /// The reply from what the browser read (shared by every browser).
    pub(crate) fn answer(&self, mut styles: CssStyles) -> CallToolResult {
        styles.mark_overridden();
        let left_out = styles.select(self);
        styles.reply(left_out)
    }
}

/// The error of a selector that names no element.
pub(crate) fn not_found(selector: &str) -> String {
    format!(
        "Element not found: {selector}{}",
        crate::util::js::ref_hint(selector)
    )
}

/// `p#inner.box`: the element's tag, id and first classes.
pub(crate) fn element_label(name: &str, id: Option<&str>, class: Option<&str>) -> String {
    let mut label = name.to_ascii_lowercase();
    if let Some(id) = id.filter(|id| !id.is_empty()) {
        label.push('#');
        label.push_str(id);
    }
    for class in class.unwrap_or_default().split_whitespace().take(3) {
        label.push('.');
        label.push_str(class);
    }
    label
}

/// Marks, in a Firefox `getApplied` reply asked with `filter: "ua"`, the
/// rules that the same request with `filter: "user"` did not list (their
/// actors: `user`) as the browser's own: Firefox does not mark them.
pub(crate) fn mark_user_agent(applied: &mut Value, user: &std::collections::HashSet<String>) {
    let entries = applied["entries"].as_array_mut().into_iter().flatten();
    for entry in entries {
        let rule = &mut entry["rule"];
        let actor = rule["actor"].as_str().unwrap_or_default();
        if rule["type"].as_u64() != Some(100) && !user.contains(actor) {
            rule["origin"] = json!("user-agent");
        }
    }
}

/// The rule actors of a Firefox `getApplied` reply.
pub(crate) fn rule_actors(applied: &Value) -> std::collections::HashSet<String> {
    let entries = applied["entries"].as_array().into_iter().flatten();
    entries
        .filter_map(|entry| entry["rule"]["actor"].as_str().map(str::to_string))
        .collect()
}

/// How long the stylesheets `CSS.enable` announces are waited for once
/// none came (a page adding sheets forever is cut at [`SHEETS_MAX`]).
const SHEETS_QUIET: std::time::Duration = std::time::Duration::from_millis(50);

/// Longest wait for the stylesheets `CSS.enable` announces.
const SHEETS_MAX: std::time::Duration = std::time::Duration::from_secs(1);

/// The tab's `DOM` and `CSS`, for the one call that has them on
/// ([`CdpTarget::styles_turn`]): turned off as they were, however it ends.
struct Inspecting<'a> {
    target: &'a CdpTarget,
    _turn: Option<OwnedMutexGuard<()>>,
}

impl Drop for Inspecting<'_> {
    fn drop(&mut self) {
        for method in ["CSS.disable", "DOM.disable"] {
            self.target.queue_raw_command(method, json!({}));
        }
    }
}

/// The styles of the element `selector` names on Chrome. Not while its page is
/// paused in the debugger: Chrome turns `CSS` on once its stylesheets loaded,
/// and each of several calls would wait for that until the command timeout.
async fn chrome_styles(target: &CdpTarget, selector: &str) -> Result<CssStyles, String> {
    // Before the element is looked for: a profile that has the turn loads the
    // page again.
    let turn = target.styles_turn().await;
    if let Some(paused) = target.paused_here().await {
        return Err(crate::handler::debugging::paused_styles(&paused));
    }
    let params = json!({"expression": crate::util::js::element(selector)});
    let found = evaluated(target, params).await?;
    let thrown = found.pointer("/exceptionDetails/exception/description");
    if let Some(thrown) = thrown.and_then(Value::as_str) {
        return Err(thrown.to_string());
    }
    let object = found
        .pointer("/result/objectId")
        .and_then(Value::as_str)
        .ok_or_else(|| not_found(selector))?
        .to_string();
    let read = chrome_read(target, &object, turn).await;
    target.queue_raw_command("Runtime.releaseObject", json!({"objectId": object}));
    read
}

/// The styles of the remote object `object` (an element), read in the call's
/// `turn`.
async fn chrome_read(
    target: &CdpTarget,
    object: &str,
    turn: Option<OwnedMutexGuard<()>>,
) -> Result<CssStyles, String> {
    let described = command(target, "DOM.describeNode", json!({"objectId": object})).await?;
    let label = chrome_label(&described["node"]);
    let _on = Inspecting {
        target,
        _turn: turn,
    };
    command(target, "DOM.enable", json!({})).await?;
    command(target, "DOM.getDocument", json!({"depth": 0})).await?;
    let requested = command(target, "DOM.requestNode", json!({"objectId": object})).await?;
    let node = json!({"nodeId": requested["nodeId"]});
    // Subscribed first: CSS.enable announces the stylesheets loaded.
    let mut events = target.on_domain("CSS");
    command(target, "CSS.enable", json!({})).await?;
    let (mut sheets, constructed) = stylesheet_urls(&mut events).await;
    if !constructed.is_empty()
        && let Some(url) = document_url(target, object).await
    {
        let named = constructed.into_iter().map(|id| (id, url.clone()));
        sheets.urls.extend(named);
    }
    let matched = command(target, "CSS.getMatchedStylesForNode", node.clone()).await?;
    let computed = command(target, "CSS.getComputedStyleForNode", node).await?;
    Ok(from_chrome(&label, &matched, &computed, &sheets))
}

/// The longhands of `names` as the page expands them (see
/// [`longhands_lookup`]); nothing is asked for none.
async fn chrome_longhands(
    target: &CdpTarget,
    names: &[String],
) -> Result<BTreeMap<String, Vec<String>>, String> {
    if names.is_empty() {
        return Ok(BTreeMap::new());
    }
    let params = json!({"expression": longhands_lookup(names), "returnByValue": true});
    let answer = evaluated(target, params).await?;
    Ok(read_longhands(&answer["result"]["value"]))
}

/// The label of a CDP `DOM.Node` (its attributes are a flat name, value list).
fn chrome_label(node: &Value) -> String {
    let attributes: Vec<&str> = node["attributes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let attribute = |name: &str| {
        let mut pairs = attributes.chunks(2);
        pairs
            .find(|pair| pair[0] == name)
            .and_then(|pair| pair.get(1).copied())
    };
    let name = node["localName"].as_str().unwrap_or("element");
    element_label(name, attribute("id"), attribute("class"))
}

/// The stylesheets `CSS.styleSheetAdded` announces: the URL of each by
/// id (Chrome gives an inline `<style>` its document's URL), those placed
/// in no source (see [`ChromeSheets`]), and the ids of the constructed
/// ones, which have no URL.
async fn stylesheet_urls(
    events: &mut cdp_browser_lite::EventFilter,
) -> (ChromeSheets, Vec<String>) {
    use tokio_stream::StreamExt;
    let deadline = tokio::time::Instant::now() + SHEETS_MAX;
    let (mut sheets, mut constructed) = (ChromeSheets::default(), Vec::new());
    while tokio::time::Instant::now() < deadline {
        let Ok(Some(event)) = tokio::time::timeout(SHEETS_QUIET, events.next()).await else {
            break;
        };
        let Ok(event) = event else { continue };
        if event.method.as_deref() != Some("CSS.styleSheetAdded") {
            continue;
        }
        let header = event.params.as_ref().map_or(&Value::Null, |p| &p["header"]);
        let Some(id) = header["styleSheetId"].as_str() else {
            continue;
        };
        if header["isConstructed"] == true
            || (header["isInline"] == true && header["isMutable"] == true)
        {
            sheets.unsourced.insert(id.to_string());
        }
        let url = header["sourceURL"].as_str().filter(|url| !url.is_empty());
        match url {
            Some(url) => {
                sheets.urls.insert(id.to_string(), url.to_string());
            }
            None if header["isConstructed"] == true => constructed.push(id.to_string()),
            None => {}
        }
    }
    (sheets, constructed)
}

/// The URL of the document of the element `object`: a constructed
/// sheet's rules name it, as an inline `<style>`'s name theirs, and as on
/// Firefox (#332, `sheet_matrix.py`: Chrome named no sheet).
async fn document_url(target: &CdpTarget, object: &str) -> Option<String> {
    let params = json!({"objectId": object, "returnByValue": true,
        "functionDeclaration": concat!("function () { ", native!(), " return native(this.ownerDocument, 'URL'); }")});
    let answer = command(target, "Runtime.callFunctionOn", params)
        .await
        .ok()?;
    answer["result"]["value"].as_str().map(str::to_string)
}

/// `method`'s result, or why Chrome refused it.
async fn command(target: &CdpTarget, method: &str, params: Value) -> Result<Value, String> {
    let reply = target.send_raw_command(method, params).await;
    result_of(method, reply)
}

/// The result of a snippet evaluated as `params` say, or why Chrome refused it.
async fn evaluated(target: &CdpTarget, params: Value) -> Result<Value, String> {
    result_of("Runtime.evaluate", target.evaluate_own(params).await)
}

/// The result `reply`, to `method`, holds, or why Chrome refused it.
fn result_of(
    method: &str,
    reply: cdp_browser_lite::CdpResult<cdp_browser_lite::WsResponse>,
) -> Result<Value, String> {
    let failure = format!("Chrome refused {method}");
    let reply = reply.map_err(|e| crate::handler::cdp_failure(&failure, &e))?;
    Ok(reply.result.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(args: Value) -> GetCssStylesTool {
        serde_json::from_value(args).unwrap()
    }

    fn rule(selector: &str, declarations: &[(&str, &str, bool)]) -> CssRule {
        CssRule {
            selector: selector.into(),
            origin: "author".into(),
            declarations: declarations
                .iter()
                .map(|(name, value, important)| Declaration {
                    name: (*name).into(),
                    value: (*value).into(),
                    important: *important,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    /// An inspected element whose ancestors no rule names.
    fn inspected(label: &str) -> Inspected {
        Inspected {
            label: label.into(),
            ..Default::default()
        }
    }

    fn overridden(rule: &CssRule) -> Vec<bool> {
        rule.declarations.iter().map(|d| d.overridden).collect()
    }

    /// The longhands the browsers give these shorthands (Chrome 158 and
    /// Firefox 162, `longhands_lookup`; `font`'s other longhands left out).
    fn expansion(shorthands: &[&str]) -> BTreeMap<String, Vec<String>> {
        let sides = |name: &str, suffix: &str| -> Vec<String> {
            ["top", "right", "bottom", "left"]
                .iter()
                .map(|side| format!("{name}-{side}{suffix}"))
                .collect()
        };
        let all = [
            ("margin", sides("margin", "")),
            ("padding", sides("padding", "")),
            ("border-color", sides("border", "-color")),
            (
                "inset",
                sides("", "").iter().map(|s| s[1..].to_string()).collect(),
            ),
            ("gap", vec!["row-gap".into(), "column-gap".into()]),
            (
                "font",
                vec![
                    "font-size".into(),
                    "line-height".into(),
                    "font-family".into(),
                ],
            ),
            (
                "outline",
                vec![
                    "outline-color".into(),
                    "outline-style".into(),
                    "outline-width".into(),
                ],
            ),
        ];
        all.into_iter()
            .filter(|(name, _)| shorthands.contains(name))
            .map(|(name, set)| (name.to_string(), set))
            .collect()
    }

    fn note_of(styles: &CssStyles) -> String {
        let reply = styles.reply(0);
        let text = reply.content[0].as_text_content().unwrap().text.clone();
        let note = text.lines().find(|l| l.starts_with("Note: `overridden`"));
        note.unwrap_or_default().to_string()
    }

    /// ISSUE-59: the declaration of highest priority wins; an `!important`
    /// one beats every normal one; an invalid one never wins.
    #[test]
    fn overridden_declarations_are_marked() {
        let mut styles = CssStyles {
            matched: vec![
                rule("element.style", &[("font-weight", "bold", false)]),
                rule(
                    "#inner",
                    &[("color", "red", false), ("padding", "2px", false)],
                ),
                rule(
                    ".box",
                    &[("color", "green", true), ("padding", "9px", false)],
                ),
            ],
            ..Default::default()
        };
        styles.matched[0].declarations.push(Declaration {
            name: "padding".into(),
            value: "x y z w q".into(),
            invalid: true,
            ..Default::default()
        });
        styles.mark_overridden();
        assert_eq!(overridden(&styles.matched[0]), [false, false]);
        assert_eq!(overridden(&styles.matched[1]), [true, false]);
        assert_eq!(overridden(&styles.matched[2]), [false, true]);
    }

    /// #308: among `!important` declarations the layers rank the other
    /// way round: an earlier layer beats a later one, any layer beats the
    /// unlayered rules, and the `style` attribute beats them all; a later
    /// declaration of a rule beats an earlier one. The rules come in the
    /// order of normal declarations (a later layer first).
    #[test]
    fn important_declarations_rank_layers_the_other_way_round() {
        let layered = |selector: &str, layer: &str, value: &str| {
            let mut rule = rule(selector, &[("color", value, true)]);
            if !layer.is_empty() {
                rule.at_rules = vec![format!("@layer {layer}")];
            }
            rule
        };
        // Given `@layer base, theme`, each setting color !important
        let mut styles = CssStyles {
            matched: vec![
                layered("#t", "", "green"),
                layered("#t", "theme", "blue"),
                layered("#t", "base", "red"),
            ],
            ..Default::default()
        };
        // When they are marked, Then base's wins
        styles.mark_overridden();
        let applied = |styles: &CssStyles| -> Vec<bool> {
            styles.matched.iter().flat_map(overridden).collect()
        };
        assert_eq!(applied(&styles), [true, true, false]);
        // And the style attribute's beats them; normal ones lose to all
        styles
            .matched
            .insert(0, rule("element.style", &[("color", "black", true)]));
        styles.matched.push(rule("p", &[("color", "pink", false)]));
        styles.matched[0].origin = "inline-style".into();
        styles.mark_overridden();
        assert_eq!(applied(&styles), [false, true, true, true, true]);
        // And in one rule the later declaration wins
        let mut twice = CssStyles {
            matched: vec![rule(
                "#t",
                &[("color", "red", false), ("color", "blue", false)],
            )],
            ..Default::default()
        };
        twice.mark_overridden();
        assert_eq!(overridden(&twice.matched[0]), [true, false]);
    }

    /// #308's family: the `overridden` mark compares the declarations of
    /// one property; a reply that lists a shorthand and one of its
    /// longhands (`margin: 0` over `margin-top: 40px`: neither is marked,
    /// and the computed value is the shorthand's) says they were not
    /// compared and points to `computed`. Custom properties, whose names
    /// mean nothing to each other, and a reply without such a pair, get no
    /// note.
    #[test]
    fn a_shorthand_and_its_longhand_are_said_not_compared() {
        let text = |styles: &CssStyles| -> String {
            let reply = styles.reply(0);
            reply.content[0].as_text_content().unwrap().text.clone()
        };
        // Given a shorthand of higher priority than one of its longhands
        let mut styles = CssStyles {
            matched: vec![
                rule("#t", &[("margin", "0", false)]),
                rule(
                    "div",
                    &[("margin-top", "40px", false), ("color", "red", false)],
                ),
            ],
            longhands: expansion(&["margin"]),
            ..Default::default()
        };
        styles.mark_overridden();
        // Then neither is marked, and the reply says why
        assert_eq!(overridden(&styles.matched[0]), [false]);
        assert_eq!(overridden(&styles.matched[1]), [false, false]);
        assert!(
            text(&styles).ends_with("Note: `overridden` compares the declarations of one property: 'margin' and 'margin-top' are not compared with each other; `computed` says which applies."),
            "{}",
            text(&styles)
        );
        // And custom properties, or properties named apart, get no note
        let plain = CssStyles {
            matched: vec![
                rule(
                    "#t",
                    &[("--gap", "1px", false), ("--gap-wide", "2px", false)],
                ),
                rule("div", &[("color", "red", false), ("margin", "0", false)]),
            ],
            longhands: expansion(&["margin"]),
            ..Default::default()
        };
        assert!(!text(&plain).contains("Note:"), "{}", text(&plain));
    }

    /// #318: a shorthand and a longhand are told by the longhands the
    /// browser expands the shorthand into, not by their names: `gap` and
    /// `row-gap`, `inset` and `top`, `font` and `line-height`,
    /// `border-color` and `border-top-color` are noted, every pair is
    /// named, and `outline` and `outline-offset`, named alike, are not.
    #[test]
    fn shorthands_are_told_by_the_longhands_they_set() {
        let pair = |short: &str, long: &str| CssStyles {
            matched: vec![
                rule("#t", &[(short, "0", false)]),
                rule("div", &[(long, "1px", false)]),
            ],
            longhands: expansion(&[short]),
            ..Default::default()
        };
        for (short, long) in [
            ("gap", "row-gap"),
            ("inset", "top"),
            ("font", "line-height"),
            ("border-color", "border-top-color"),
        ] {
            // Given a shorthand whose longhand is named otherwise, either way round
            for styles in [pair(short, long), {
                let mut swapped = pair(short, long);
                swapped.matched.reverse();
                swapped
            }] {
                // Then the reply names them, the shorthand first
                let wanted = format!("'{short}' and '{long}' are not compared");
                assert!(note_of(&styles).contains(&wanted), "{}", note_of(&styles));
            }
        }
        // And properties named alike that set nothing in common are not noted
        assert_eq!(note_of(&pair("outline", "outline-offset")), "");
        // And every pair is named
        let two = CssStyles {
            matched: vec![
                rule("#t", &[("margin", "0", false), ("gap", "0", false)]),
                rule(
                    "div",
                    &[("margin-top", "4px", false), ("row-gap", "5px", false)],
                ),
            ],
            longhands: expansion(&["margin", "gap"]),
            ..Default::default()
        };
        assert!(
            note_of(&two).contains("'margin' and 'margin-top', 'gap' and 'row-gap' are not"),
            "{}",
            note_of(&two)
        );
    }

    /// #361: an ancestor's rules keep its distance from the element when a
    /// nearer one has none, or none of the properties asked for.
    #[test]
    fn an_ancestor_keeps_its_distance() {
        // Given a parent that sets the font and a great-grandparent the color
        let styles = || CssStyles {
            inherited: vec![
                (1, vec![rule(".parent", &[("font-size", "9px", false)])]),
                (2, vec![]),
                (3, vec![rule(".outer", &[("color", "blue", false)])]),
            ],
            ..Default::default()
        };
        let distances = |args: Value| -> Vec<Value> {
            let mut styles = styles();
            styles.select(&tool(args));
            let json = styles.to_json();
            let inherited = json["inherited"].as_array().unwrap().iter();
            inherited.map(|i| i["distance"].clone()).collect()
        };
        // Then each keeps its own, whatever is left out
        assert_eq!(
            distances(json!({"selector": "p", "include_inherited": true})),
            [1, 3]
        );
        let color = json!({"selector": "p", "include_inherited": true, "properties": ["color"]});
        assert_eq!(distances(color), [3]);
    }

    /// #318: the page is asked for the longhands of what is declared and
    /// asked for (no custom property), each set to `initial` in a style of
    /// no document, and its JSON answer is read; another answer gives none.
    #[test]
    fn the_page_expands_the_shorthands() {
        let styles = CssStyles {
            matched: vec![rule("#t", &[("Gap", "0", false), ("--x", "1", false)])],
            inherited: vec![(1, vec![rule("body", &[("font", "12px serif", false)])])],
            ..Default::default()
        };
        let args = tool(json!({"selector": "#t", "properties": ["inset", "gap"]}));
        assert_eq!(styles.to_expand(&args), ["font", "gap", "inset"]);
        let snippet = longhands_lookup(&styles.to_expand(&args));
        assert!(
            snippet.contains(r#"for (const name of ["font","gap","inset"])"#),
            "{snippet}"
        );
        assert!(snippet.contains("style.setProperty(name, 'initial')"));
        let answer = json!(r#"{"gap": ["row-gap", "column-gap"]}"#);
        assert_eq!(
            read_longhands(&answer),
            BTreeMap::from([(
                "gap".to_string(),
                vec!["row-gap".into(), "column-gap".into()]
            )])
        );
        assert!(read_longhands(&json!({"type": "object"})).is_empty());
    }

    /// ISSUE-59: `properties` keeps those declarations (a shorthand its
    /// longhands too) and the rules that have one; the computed values are
    /// those of the declared properties; user-agent rules are left out by
    /// default; past `max_rules` the rest is counted.
    #[test]
    fn selection_follows_the_arguments() {
        let mut ua = rule("p", &[("display", "block", false)]);
        ua.origin = "user-agent".into();
        let styles = CssStyles {
            matched: vec![
                rule(
                    "#inner",
                    &[("color", "red", false), ("padding", "2px", false)],
                ),
                rule(".box", &[("margin", "4px", false)]),
                ua,
            ],
            computed: [
                ("color", "red"),
                ("color-scheme", "normal"),
                ("padding-top", "2px"),
                ("margin-top", "4px"),
                ("display", "block"),
                ("width", "10px"),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
            longhands: expansion(&["margin", "padding"]),
            ..Default::default()
        };
        let mut all = styles.clone();
        assert_eq!(all.select(&tool(json!({"selector": "p"}))), 0);
        assert_eq!(all.matched.len(), 2, "no user-agent rule");
        let keys: Vec<&str> = all.computed.keys().map(String::as_str).collect();
        // `color` is computed itself: not `color-scheme` (ISSUE-59)
        assert_eq!(keys, ["color", "margin-top", "padding-top"]);
        let mut padding = styles.clone();
        padding.select(&tool(json!({"selector": "p", "properties": ["padding"]})));
        assert_eq!(padding.matched.len(), 1);
        assert_eq!(padding.matched[0].declarations.len(), 1);
        assert_eq!(padding.computed.keys().collect::<Vec<_>>(), ["padding-top"]);
        let mut one = styles.clone();
        let args = tool(json!({"selector": "p", "max_rules": 1, "include_user_agent": true}));
        assert_eq!(one.select(&args), 2);
        assert_eq!(one.matched.len(), 1);
        assert_eq!(
            styles
                .clone()
                .select(&tool(json!({"selector": "p", "max_rules": 0}))),
            1
        );
    }

    /// ISSUE-59: the reply's JSON and its first line.
    #[test]
    fn replies_show_the_cascade() {
        let mut styles = CssStyles {
            element: "p#inner".into(),
            matched: vec![CssRule {
                stylesheet: Some("http://a/".into()),
                line: Some(3),
                column: Some(0),
                at_rules: vec!["@media (min-width: 100px)".into()],
                ..rule("#inner", &[("color", "red", false)])
            }],
            pseudo_elements: vec![(
                "::before".into(),
                vec![rule("#inner::before", &[("content", "\"x\"", false)])],
            )],
            computed: [("color".to_string(), "red".to_string())].into(),
            ..Default::default()
        };
        styles.matched[0].declarations[0].invalid = true;
        assert_eq!(
            styles.to_json(),
            json!({"element": "p#inner",
                "matched": [{"selector": "#inner", "origin": "author", "stylesheet": "http://a/", "line_number": 3, "column_number": 0,
                    "at_rules": ["@media (min-width: 100px)"], "declarations": [{"name": "color", "value": "red", "invalid": true}]}],
                "pseudo_elements": [{"pseudo": "::before", "rules": [{"selector": "#inner::before", "origin": "author", "declarations": [{"name": "content", "value": "\"x\""}]}]}],
                "computed": {"color": "red"}})
        );
        let text = match &styles.reply(4).content[0] {
            rust_mcp_sdk::schema::ContentBlock::TextContent(t) => t.text.clone(),
            _ => String::new(),
        };
        assert!(
            text.starts_with("Styles of p#inner: 1 matched rule(s), highest priority first."),
            "{text}"
        );
        assert!(
            text.ends_with(
                "Note: 4 more rule(s) left out: raise max_rules, or ask for some properties."
            ),
            "{text}"
        );
    }

    /// A Chrome `CSS.getMatchedStylesForNode` reply: a style attribute, a
    /// user-agent rule, an `!important` one, an invalid one, one in
    /// `@media`, a `::before` and an ancestor's.
    fn chrome_matched() -> Value {
        let prop = |name: &str, value: &str, declared: bool| {
            let mut p = json!({"name": name, "value": value});
            if declared {
                p["range"] = json!({"startLine": 0});
            }
            p
        };
        let css = |selector: &str, line: u32, props: Vec<Value>| {
            json!({"rule": {"origin": "regular", "styleSheetId": "s1",
            "selectorList": {"text": selector, "selectors": [{"text": selector, "range": {"startLine": line, "startColumn": 1}}]},
            "style": {"cssProperties": props}}})
        };
        let mut boxed = css(
            ".box",
            2,
            vec![
                prop("color", "green !important", true),
                prop("margin-top", "4px", false),
            ],
        );
        boxed["rule"]["style"]["cssProperties"][0]["important"] = json!(true);
        let mut media = css("#inner", 4, vec![prop("border", "1px solid black", true)]);
        media["rule"]["media"] = json!([{"text": "(min-width: 100px)", "source": "mediaRule"}]);
        let mut bad = css("#inner", 3, vec![prop("colr", "x", true)]);
        bad["rule"]["style"]["cssProperties"][0]["parsedOk"] = json!(false);
        let ua = json!({"rule": {"origin": "user-agent", "selectorList": {"text": "p", "selectors": [{"text": "p"}]}, "style": {"cssProperties": [prop("display", "block", false)]}}});
        json!({
            "inlineStyle": {"cssProperties": [prop("font-weight", "bold", true), prop("font-style", "normal", false)]},
            "matchedCSSRules": [ua, boxed, bad, media],
            "pseudoElements": [{"pseudoType": "before", "matches": [css("#inner::before", 6, vec![prop("content", "\"x\"", true)])]}],
            "inherited": [{"matchedCSSRules": []}, {"matchedCSSRules": [css("#outer", 1, vec![prop("color", "blue", true)])]}],
        })
    }

    /// The sheet `s1` of `http://a/page.html`, and the `unsourced` ids.
    fn chrome_sheets(unsourced: &[&str]) -> ChromeSheets {
        ChromeSheets {
            urls: HashMap::from([("s1".to_string(), "http://a/page.html".to_string())]),
            unsourced: unsourced.iter().map(|id| id.to_string()).collect(),
        }
    }

    /// #336 (Chrome): the rules of a sheet Chrome places in a text of its
    /// own (a constructed sheet, an inline `<style>` the page changed) have
    /// no position, and keep their sheet.
    #[test]
    fn chrome_rules_of_an_unsourced_sheet_have_no_position() {
        // Given the rules of the sheet s1, placed in no source
        let sheets = chrome_sheets(&["s1"]);
        // When they are read
        let styles = from_chrome("p#inner", &chrome_matched(), &json!({}), &sheets);
        // Then none has a position, and each names its sheet
        let media = &styles.matched[1];
        assert_eq!((media.line, media.column), (None, None));
        assert_eq!(media.stylesheet.as_deref(), Some("http://a/page.html"));
        assert!(styles.matched.iter().all(|r| r.line.is_none()));
    }

    /// #336 (Chrome): `CSS.styleSheetAdded` tells the sheets placed in no
    /// source: a constructed one, and an inline `<style>` once mutable (the
    /// page changed it through the CSSOM); not an inline one unchanged,
    /// nor a `<link>`ed one, changed or not.
    #[tokio::test]
    async fn chrome_sheets_in_no_source_are_told_by_their_header() {
        // Given a sheet of each kind announced
        let header = |id: &str, extra: Value| {
            let mut header = json!({"styleSheetId": id, "sourceURL": "http://a/x.css"});
            for (key, value) in extra.as_object().into_iter().flatten() {
                header[key] = value.clone();
            }
            json!({"header": header})
        };
        let announced = vec![
            header(
                "constructed",
                json!({"isConstructed": true, "isMutable": true, "sourceURL": ""}),
            ),
            header(
                "inline-changed",
                json!({"isInline": true, "isMutable": true}),
            ),
            header("inline", json!({"isInline": true, "isMutable": false})),
            header(
                "link-changed",
                json!({"isInline": false, "isMutable": true}),
            ),
        ];
        let (sender, receiver) = tokio::sync::broadcast::channel(8);
        let mut events = cdp_browser_lite::EventFilter::new(receiver, "CSS");
        for params in announced {
            let event = cdp_browser_lite::WsResponse {
                method: Some("CSS.styleSheetAdded".into()),
                params: Some(params),
                ..Default::default()
            };
            sender.send(event).unwrap();
        }
        // When they are read
        let (sheets, constructed) = stylesheet_urls(&mut events).await;
        // Then the constructed one and the changed inline one are in no source
        let mut unsourced: Vec<&String> = sheets.unsourced.iter().collect();
        unsourced.sort();
        assert_eq!(unsourced, ["constructed", "inline-changed"]);
        assert_eq!(constructed, ["constructed"]);
        assert_eq!(sheets.urls.len(), 3);
    }

    /// ISSUE-59 (Chrome): rules in priority order (the `style` attribute,
    /// then the matched rules from the last), only the declared
    /// properties (not Chrome's longhands), their stylesheet's URL and
    /// place, at-rules, pseudo-elements and ancestors; the computed values.
    #[test]
    fn chrome_styles_are_read() {
        let matched = chrome_matched();
        let computed = json!({"computedStyle": [{"name": "color", "value": "rgb(0, 128, 0)"}]});
        let styles = from_chrome("p#inner", &matched, &computed, &chrome_sheets(&[]));
        let selectors: Vec<&str> = styles.matched.iter().map(|r| r.selector.as_str()).collect();
        assert_eq!(
            selectors,
            ["element.style", "#inner", "#inner", ".box", "p"]
        );
        assert_eq!(
            styles.matched[0].declarations.len(),
            1,
            "only declared properties"
        );
        assert_eq!(styles.matched[0].origin, "inline-style");
        let media = &styles.matched[1];
        assert_eq!(
            (media.line, media.column, media.at_rules.clone()),
            (
                Some(4),
                Some(1),
                vec!["@media (min-width: 100px)".to_string()]
            )
        );
        assert_eq!(media.stylesheet.as_deref(), Some("http://a/page.html"));
    }

    /// ISSUE-59 (Chrome): invalid and `!important` declarations, the
    /// user-agent rule, pseudo-elements, ancestors and computed values.
    #[test]
    fn chrome_declarations_are_marked() {
        let computed = json!({"computedStyle": [{"name": "color", "value": "rgb(0, 128, 0)"}]});
        let styles = from_chrome("p#inner", &chrome_matched(), &computed, &chrome_sheets(&[]));
        assert!(styles.matched[2].declarations[0].invalid);
        let important = &styles.matched[3].declarations[0];
        assert_eq!(
            (important.value.as_str(), important.important),
            ("green", true)
        );
        assert_eq!(styles.matched[4].origin, "user-agent");
        assert_eq!(
            styles.matched[4].declarations.len(),
            1,
            "a user-agent rule's properties are all declared"
        );
        assert_eq!(styles.pseudo_elements[0].0, "::before");
        assert_eq!(styles.inherited[1].0, 2);
        assert_eq!(styles.inherited[1].1[0].selector, "#outer");
        assert_eq!(styles.computed["color"], "rgb(0, 128, 0)");
    }

    /// ISSUE-59 (Firefox): the rules a `filter: "ua"` request adds to the
    /// `filter: "user"` one are the browser's: no stylesheet of the page.
    #[test]
    fn firefox_user_agent_rules_are_marked() {
        let entry = |actor: &str, kind: u64| {
            json!({"inherited": null, "pseudoElement": "",
            "rule": {"actor": actor, "type": kind, "selectors": ["p"], "declarations": [{"name": "display", "value": "block"}]}})
        };
        let user = json!({"entries": [entry("r1", 1), entry("r0", 100)]});
        let mut both = json!({"entries": [entry("r0", 100), entry("r1", 1), entry("r9", 1)]});
        mark_user_agent(&mut both, &rule_actors(&user));
        let styles = from_firefox(
            &inspected("p"),
            &both,
            &json!({}),
            &page_sheets("http://a/"),
        );
        let origins: Vec<&str> = styles.matched.iter().map(|r| r.origin.as_str()).collect();
        assert_eq!(origins, ["inline-style", "author", "user-agent"]);
        assert_eq!(styles.matched[2].stylesheet, None);
        assert_eq!(styles.matched[1].stylesheet.as_deref(), Some("http://a/"));
    }

    /// A Chrome page whose `#inner` is matched by one rule of `s1`
    /// (`#nope` names nothing).
    fn css_page(mock: &cdp_browser_lite::test_support::mock_devtools::MockDevTools) {
        mock.respond_with("Runtime.evaluate", |params| {
            let missing = params["expression"].to_string().contains("#nope");
            let value = match missing {
                true => json!({"type": "object", "subtype": "null", "value": null}),
                false => json!({"type": "object", "objectId": "o1"}),
            };
            json!({"result": {"result": value}})
        });
        mock.respond_with("DOM.describeNode", |_| {
            json!({"result": {"node": {"localName": "p", "backendNodeId": 40, "attributes": ["id", "inner", "class", "box"]}}})
        });
        mock.respond_with("DOM.requestNode", |_| json!({"result": {"nodeId": 7}}));
        mock.respond_with("CSS.getMatchedStylesForNode", |_| {
            let rule = json!({"rule": {"origin": "regular", "styleSheetId": "s1",
                "selectorList": {"text": "#inner", "selectors": [{"text": "#inner", "range": {"startLine": 3, "startColumn": 0}}]},
                "style": {"cssProperties": [{"name": "color", "value": "red", "range": {}}]}}});
            json!({"result": {"matchedCSSRules": [rule]}})
        });
        mock.respond_with("CSS.getComputedStyleForNode", |_| {
            json!({"result": {"computedStyle": [{"name": "color", "value": "rgb(255, 0, 0)"}]}})
        });
    }

    /// #332 (Chrome): a rule of a constructed sheet, which Chrome announces
    /// without a URL, names the element's document, as an inline `<style>`
    /// does.
    #[tokio::test]
    async fn chrome_constructed_sheets_name_the_document() {
        use crate::handler::cdp_domains::tests::{
            call, fire_events_after, mock_handler, reply_text, spawn_recording_mock,
        };
        // Given a rule of a constructed sheet
        let mock = spawn_recording_mock().await;
        css_page(mock);
        let sheet =
            json!({"header": {"styleSheetId": "s1", "sourceURL": "", "isConstructed": true}});
        fire_events_after(mock, "CSS.enable", vec![("CSS.styleSheetAdded", sheet)]);
        mock.respond_with(
            "Runtime.callFunctionOn",
            |_| json!({"result": {"result": {"type": "string", "value": "http://a/page.html"}}}),
        );
        let handler = mock_handler(mock.http_port);
        // When get_css_styles reads the element
        let reply = GetCssStylesTool::handle(
            call("get_css_styles", json!({"selector": "#inner"})),
            &handler,
        )
        .await
        .unwrap();
        // Then the rule names the element's document
        let text = reply_text(&reply);
        assert!(
            text.contains("\"stylesheet\": \"http://a/page.html\""),
            "{text}"
        );
        let asked = &mock.commands_named("Runtime.callFunctionOn")[0].params;
        assert_eq!(asked["objectId"], "o1");
    }

    /// The reply to `get_css_styles` of `selector` in a tab that shows
    /// [`css_page`], whose rules are of the sheet `http://a/page.html`, and the
    /// mock that answered.
    async fn styled(
        selector: &str,
    ) -> (
        Result<String, String>,
        &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools,
    ) {
        use crate::handler::cdp_domains::tests::{
            call, fire_events_after, mock_handler, register_tab_on, reply_text,
            spawn_recording_mock,
        };
        let mock = spawn_recording_mock().await;
        css_page(mock);
        let sheet = json!({"header": {"styleSheetId": "s1", "sourceURL": "http://a/page.html"}});
        fire_events_after(mock, "CSS.enable", vec![("CSS.styleSheetAdded", sheet)]);
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        register_tab_on(&session, mock.http_port).await;
        let asked = call("get_css_styles", json!({ "selector": selector }));
        let reply = GetCssStylesTool::handle(asked, &handler).await;
        let text = reply.map(|reply| reply_text(&reply).to_string());
        (text.map_err(|e| e.to_string()), mock)
    }

    /// ISSUE-59 (Chrome): the element is found by the shared snippet and read
    /// with the CSS domain (its stylesheets' URLs from the sheets announced
    /// on CSS.enable); a selector that names nothing fails saying so.
    #[tokio::test]
    async fn chrome_reads_the_element_styles() {
        let (reply, mock) = styled("#inner").await;
        let text = reply.unwrap();
        for part in [
            "Styles of p#inner.box: 1 matched rule(s)",
            "\"stylesheet\": \"http://a/page.html\"",
            "\"color\": \"rgb(255, 0, 0)\"",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
        // The page is asked for the longhands of what is declared (#318)
        let evaluated = mock.commands_named("Runtime.evaluate");
        let expanded = &evaluated.last().unwrap().params;
        assert_eq!(expanded["returnByValue"], true);
        let expression = expanded["expression"].as_str().unwrap_or_default();
        assert!(expression.contains(r#"of ["color"]"#), "{expression}");
        let (error, _) = styled("#nope").await;
        assert_eq!(error, Err(not_found("#nope")));
    }

    /// #443: the `CSS` of a tab is on for one call at a time, whether that ends
    /// well or not: of two sent at once, the first to end turned it off for the
    /// other. In the tab's own session: as one of the call's ended, Chrome took
    /// back the `media` the tab emulates.
    #[tokio::test]
    async fn chrome_reads_styles_one_call_at_a_time() {
        use crate::handler::cdp_domains::tests::{
            call, mock_handler, received, register_tab_on, spawn_recording_mock,
        };
        for fails in [false, true] {
            // Given a tab, whose element is found, or gone meanwhile
            let mock = spawn_recording_mock().await;
            css_page(mock);
            if fails {
                let gone = json!({"error": {"code": -32000, "message": "gone"}});
                mock.respond_with("DOM.requestNode", move |_| gone.clone());
            }
            let handler = mock_handler(mock.http_port);
            let session = handler.session(None).await.unwrap();
            register_tab_on(&session, mock.http_port).await;
            session.target(None).await.unwrap();
            mock.clear_commands();
            // When two calls read styles at once
            let read = || {
                let asked = call("get_css_styles", json!({"selector": "#inner"}));
                GetCssStylesTool::handle(asked, &handler)
            };
            let (one, other) = tokio::join!(read(), read());
            assert_eq!((one.is_err(), other.is_err()), (fails, fails));
            // Then the domains went on and off for one, and then for the other
            received(mock, "DOM.disable", 2).await;
            let sent = mock.commands().into_iter();
            let sent = sent.filter(|c| c.method.ends_with("able"));
            let turned: Vec<String> = sent.map(|c| c.method).collect();
            let on: &[&str] = match fails {
                false => &["DOM.enable", "CSS.enable"],
                true => &["DOM.enable"],
            };
            let turn = [on, &["CSS.disable", "DOM.disable"]].concat();
            assert_eq!(turned, [turn.clone(), turn].concat());
            // and each looked for its element in its turn
            let sent = mock.commands().into_iter().map(|c| c.method);
            let sent: Vec<String> = sent.collect();
            let places = |method: &str| -> Vec<usize> {
                let places = sent.iter().enumerate();
                places
                    .filter(|(_, m)| *m == method)
                    .map(|(at, _)| at)
                    .collect()
            };
            assert!(places("DOM.describeNode")[1] > places("DOM.disable")[0]);
            // in no session of theirs
            let attached = mock.commands_named("Target.attachToTarget");
            assert!(attached.is_empty(), "{attached:?}");
            assert_eq!(mock.commands_named("Runtime.releaseObject").len(), 2);
        }
    }

    /// Chrome turns `CSS` on once the page's stylesheets loaded, which waits for
    /// a page paused in the debugger: said at once, not after 10 s for each call.
    /// One whose frame of another origin is paused runs on, and answers.
    #[tokio::test]
    async fn chrome_reads_no_styles_of_a_paused_page() {
        use crate::handler::cdp_domains::tests::{call, mock_handler, spawn_recording_mock};
        for frame in [None, Some("the frame's session")] {
            // Given a page paused, or its frame
            let mock = spawn_recording_mock().await;
            css_page(mock);
            let handler = mock_handler(mock.http_port);
            let session = handler.session(None).await.unwrap();
            let state = session.debugger_state(None).unwrap();
            state.lock().await.paused_call_frame_id = Some("f1".into());
            state.lock().await.paused_frame = frame.map(str::to_string);
            // When the styles of an element of the page are read
            let asked = call("get_css_styles", json!({"selector": "#inner"}));
            let reply = GetCssStylesTool::handle(asked, &handler).await;
            // Then they are, or the pause is told
            let error = reply.err().map(|e| e.to_string());
            let Some(error) = error else {
                assert!(frame.is_some());
                continue;
            };
            let said =
                "The page is paused in the debugger: Chrome reads its stylesheets only once it";
            assert!(frame.is_none() && error.starts_with(said), "{error}");
            assert!(mock.commands_named("DOM.enable").is_empty());
        }
    }

    /// Sheets of a page `page` none of which was found elsewhere.
    fn page_sheets(page: &str) -> Sheets {
        Sheets {
            page: page.into(),
            ..Default::default()
        }
    }

    /// The captured `getApplied` reply of `button#go` (r9 CSS page).
    fn captured_applied() -> Value {
        let captured = include_str!("../../tests/fixtures/rdp/css-get-applied.json");
        serde_json::from_str(captured).unwrap()
    }

    /// ISSUE-86 (Firefox 159, captured): each sheet the rules come from
    /// gives its rules (selector and declarations), in the order of its
    /// first rule. #332: every rule of it, so the page tells apart two
    /// sheets that share one; each once, and none of the browser's own.
    #[test]
    fn firefox_sheets_give_their_rules() {
        let mut applied = captured_applied();
        let sheets = firefox_sheet_rules(&applied);
        let ids: Vec<&str> = sheets.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "server1.conn1.child25/windowGlobalTarget2:stylesheet:0",
                "server1.conn1.child25/windowGlobalTarget2:stylesheet:1"
            ]
        );
        let held = |sheet: &SheetRules| {
            sheet
                .rules
                .iter()
                .map(|(s, _)| s.clone())
                .collect::<Vec<_>>()
        };
        assert!(held(&sheets[1]).len() > 1, "{sheets:?}");
        assert!(
            sheets[1]
                .rules
                .contains(&(".card .btn".into(), "color: blue !important;".into())),
            "{sheets:?}"
        );
        // Given a rule listed twice, and one marked as the browser's own
        let entries = applied["entries"].as_array_mut().unwrap();
        let first = entries
            .iter()
            .position(|e| e["rule"]["parentStyleSheet"].is_string())
            .unwrap();
        let twice = entries[first].clone();
        entries.push(twice);
        let mut own = entries[first].clone();
        own["rule"]["parentStyleSheet"] = json!("ua:stylesheet:9");
        own["rule"]["origin"] = json!("user-agent");
        entries.push(own);
        // Then each rule is given once, and the browser's sheet not at all
        let again = firefox_sheet_rules(&applied);
        assert_eq!(again, sheets);
    }

    /// ISSUE-86 (Firefox 159, captured): a rule names its sheet only by
    /// `parentStyleSheet`; each sheet gives one sample rule (selector and
    /// declarations) to find it in the page, and the URL found is the
    /// rule's stylesheet (it used to be the page's for every rule). The
    /// `@container` at-rule keeps its name and query.
    #[test]
    fn firefox_rules_name_their_stylesheet() {
        let applied = captured_applied();
        // Given the sheets of the rules found in the page
        let sheets = firefox_sheet_rules(&applied);
        let page = "http://127.0.0.1:8766/r9-css.html";
        let sheet = "http://127.0.0.1:8766/r9-css.css";
        let by_id = HashMap::from([
            (sheets[0].id.clone(), page.to_string()),
            (sheets[1].id.clone(), sheet.to_string()),
        ]);
        let styles = from_firefox(
            &inspected("button#go.btn"),
            &applied,
            &json!({}),
            &Sheets {
                page: page.into(),
                by_id,
            },
        );
        // Then each rule names its own sheet
        let at = |selector: &str| {
            let rule = styles
                .matched
                .iter()
                .find(|r| r.selector == selector)
                .unwrap();
            rule.stylesheet.clone().unwrap()
        };
        assert_eq!(at("#go"), page);
        assert_eq!(at(".card .btn"), sheet);
        // And @container keeps its name and query
        let container = styles
            .matched
            .iter()
            .find(|r| r.at_rules.iter().any(|a| a.starts_with("@container")))
            .unwrap();
        assert_eq!(container.at_rules, ["@container box (min-width: 100px)"]);
        // And a sheet the page did not find is the page's, as before
        let styles = from_firefox(
            &inspected("button#go.btn"),
            &applied,
            &json!({}),
            &page_sheets(page),
        );
        assert!(
            styles
                .matched
                .iter()
                .all(|r| r.stylesheet.as_deref() != Some(sheet))
        );
    }

    /// ISSUE-86 (Chrome): a named container query keeps its name.
    #[test]
    fn chrome_container_queries_keep_their_name() {
        let rule = json!({"selectorList": {"text": ".btn", "selectors": [{"text": ".btn"}]}, "origin": "regular",
            "containerQueries": [{"text": "(min-width: 100px)", "name": "box"}, {"text": "(width > 1px)"}],
            "style": {"cssProperties": []}});
        let rule = chrome_rule(&rule, &ChromeSheets::default()).unwrap();
        assert_eq!(
            rule.at_rules,
            [
                "@container box (min-width: 100px)",
                "@container (width > 1px)"
            ]
        );
    }

    /// ISSUE-86: the page snippet looks for each sheet's rules in the
    /// element's sheets (its root's, adopted ones, imported and nested
    /// rules) and answers their URLs by id. #332: a sheet holding every
    /// rule of an id, one sheet per id, those only one sheet can hold
    /// first, then from the lowest priority up; an unreadable sheet for
    /// the one id no sheet holds.
    #[test]
    fn the_sheet_lookup_names_each_sheet() {
        let sheets = vec![
            SheetRules {
                id: "S:1".into(),
                rules: vec![(".card .btn".into(), "color: blue !important;".into())],
            },
            SheetRules {
                id: "S:2".into(),
                rules: vec![
                    (".card .btn".into(), "color: blue !important;".into()),
                    ("div".into(), "margin: 0px;".into()),
                ],
            },
        ];
        let snippet = sheet_lookup("document.querySelector('#go')", &sheets);
        assert!(
            snippet.contains("document.querySelector('#go')"),
            "{snippet}"
        );
        assert!(
            snippet.contains(r#"const wanted = [["S:1",[[".card .btn","color: blue !important;"]]],["S:2",[[".card .btn","color: blue !important;"],["div","margin: 0px;"]]]]"#),
            "{snippet}"
        );
        for part in [
            "rules.every(([sel, text]) => s.keys.has(sel + '\\n' + text))",
            "if (left.length === 1) { give(id, left[0]); given = true; }",
            "for (const [id] of wanted.slice().reverse())",
            "if (unread.length === 1 && lost.length === 1)",
            // #413: `:host` and `::slotted` rules are in the roots inside,
            // `::part` ones in those of the hosts outside
            "if (node.shadowRoot) roots.add(node.shadowRoot);",
            "slot = slot.assignedSlot) slots.unshift(slot.getRootNode());",
            "const host = native(root, 'host'); return host && host.getRootNode();",
            "for (const root of roots) for (const list of ['styleSheets', 'adoptedStyleSheets'])",
        ] {
            assert!(snippet.contains(part), "{part}");
        }
        for part in [
            "adoptedStyleSheets",
            "styleSheet",
            "cssRules",
            "selectorText",
            "cssText",
        ] {
            assert!(snippet.contains(part), "{part}");
        }
    }

    /// A Firefox `getApplied` reply with the same rules as `chrome_matched`.
    fn firefox_applied() -> Value {
        let decl = |name: &str, value: &str| json!({"name": name, "value": value, "priority": "", "isValid": true});
        let entry = |selectors: Value, line: Value, decls: Vec<Value>| {
            json!({"inherited": null, "pseudoElement": "",
            "rule": {"type": 1, "selectors": selectors, "line": line, "column": 1, "href": null, "ancestorData": [], "declarations": decls}})
        };
        let mut element = entry(Value::Null, Value::Null, vec![decl("font-weight", "bold")]);
        element["rule"]["type"] = json!(100);
        element["rule"]["href"] = json!("http://a/page.html");
        let mut media = entry(
            json!(["#inner"]),
            json!(5),
            vec![decl("border", "1px solid black")],
        );
        media["rule"]["ancestorData"] = json!([{"type": "media", "value": "(min-width: 100px)"}]);
        let mut inner = entry(
            json!(["#inner"]),
            json!(4),
            vec![decl("color", "red"), decl("colr", "x")],
        );
        inner["rule"]["declarations"][1]["isValid"] = json!(false);
        let mut boxed = entry(json!([".box"]), json!(3), vec![decl("color", "green")]);
        boxed["rule"]["declarations"][0]["priority"] = json!("important");
        let mut before = entry(
            json!(["#inner::before"]),
            json!(6),
            vec![decl("content", "\"x\"")],
        );
        before["pseudoElement"] = json!("::before");
        let mut outer = entry(json!(["#outer"]), json!(2), vec![decl("color", "blue")]);
        outer["inherited"] = json!("domnode9");
        json!({"entries": [element, media, inner, boxed, before, outer]})
    }

    /// #240 (Firefox): the at-rules are those Chrome names, alike and in its
    /// order (`@layer`, `@supports`, `@media`, `@container`): `@supports`
    /// with its condition (Firefox sends it as `conditionText`), an
    /// `@import`'s media as `@media` and its layer as `@layer`, the rest
    /// (`@scope`, nesting parents) left out; a rule in `@starting-style`,
    /// which Chrome does not count as matching, is not listed.
    #[test]
    fn firefox_at_rules_are_chromes() {
        // Given rules in each kind of ancestor, as Firefox 161 sends them
        let rule = |ancestors: Value| {
            json!({"type": 1, "selectors": [".box"], "line": 2, "column": 1, "href": null,
                "ancestorData": ancestors, "declarations": []})
        };
        let sheets = page_sheets("http://a/");
        let at_rules =
            |ancestors: Value| firefox_rule(&rule(ancestors), &sheets).map(|r| r.at_rules);
        // When they are read
        let supports = at_rules(json!([{"type": "supports", "conditionText": "(display: grid)"}]));
        let imported = at_rules(json!([
            {"type": "import", "value": "supports(display: grid) (min-width: 5px)"},
            {"type": "layer", "value": "imp"}]));
        let scoped = at_rules(
            json!([{"type": "scope", "start": ".outer", "end": ".inner"},
            {"type": "media", "value": "print"}]),
        );
        let nested = at_rules(json!([{"type": "rule", "selectors": [".outer"]}]));
        let starting = at_rules(json!([{"type": "starting-style"}]));
        // Then they read as Chrome's
        assert_eq!(
            supports,
            Some(vec!["@supports (display: grid)".to_string()])
        );
        assert_eq!(
            imported,
            Some(vec![
                "@layer imp".to_string(),
                "@media (min-width: 5px)".to_string()
            ])
        );
        assert_eq!(scoped, Some(vec!["@media print".to_string()]));
        assert_eq!(nested, Some(Vec::new()));
        assert_eq!(starting, None);
    }

    /// #336 (Firefox): a rule of a sheet the page changed through the CSSOM
    /// (its text cannot be set: Firefox gives a rule the page added the
    /// position of where its own text was parsed) has no position; one of
    /// a sheet unchanged, or of a Firefox that does not say, keeps it.
    #[test]
    fn firefox_rules_of_a_changed_sheet_have_no_position() {
        // Given a rule whose sheet was changed, one whose was not, and one
        // without the trait
        let rule = |traits: Value| {
            json!({"type": 1, "selectors": [".card"], "line": 2, "column": 3, "href": null,
                "ancestorData": [], "declarations": [], "traits": traits})
        };
        let sheets = page_sheets("http://a/");
        let position = |traits: Value| {
            let read = firefox_rule(&rule(traits), &sheets).unwrap();
            (read.line, read.column, read.stylesheet)
        };
        // When they are read
        let changed = position(json!({"canSetRuleText": false}));
        let unchanged = position(json!({"canSetRuleText": true}));
        let unsaid = position(Value::Null);
        // Then only the changed sheet's rule has no position
        let page = Some("http://a/".to_string());
        assert_eq!(changed, (None, None, page.clone()));
        assert_eq!(unchanged, (Some(1), Some(2), page.clone()));
        assert_eq!(unsaid, (Some(1), Some(2), page));
    }

    /// ISSUE-59 (Firefox): the entries of `getApplied` in their order, the
    /// `style` attribute as `element.style`, 1-based lines made 0-based,
    /// `ancestorData` as at-rules, `!important` from `priority`, pseudo-
    /// elements and ancestors apart; the computed values.
    #[test]
    fn firefox_styles_are_read() {
        let applied = firefox_applied();
        let computed = json!({"computed": {"color": {"matched": true, "value": "rgb(0, 128, 0)"}}});
        let styles = from_firefox(
            &Inspected {
                label: "p#inner".into(),
                ancestors: vec!["domnode8".into(), "domnode9".into()],
            },
            &applied,
            &computed,
            &page_sheets("http://a/page.html"),
        );
        let selectors: Vec<&str> = styles.matched.iter().map(|r| r.selector.as_str()).collect();
        assert_eq!(selectors, ["element.style", "#inner", "#inner", ".box"]);
        assert_eq!(styles.matched[0].origin, "inline-style");
        let media = &styles.matched[1];
        assert_eq!(
            (media.line, media.at_rules.clone()),
            (Some(4), vec!["@media (min-width: 100px)".to_string()])
        );
        assert_eq!(
            media.stylesheet.as_deref(),
            Some("http://a/page.html"),
            "an inline <style> is the page's"
        );
        assert!(styles.matched[2].declarations[1].invalid);
        assert!(styles.matched[3].declarations[0].important);
        assert_eq!(styles.pseudo_elements[0].0, "::before");
        assert_eq!(styles.inherited[0].0, 2);
        assert_eq!(styles.inherited[0].1[0].selector, "#outer");
        assert_eq!(styles.computed["color"], "rgb(0, 128, 0)");
    }
}
