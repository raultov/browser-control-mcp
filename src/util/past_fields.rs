//! A form read past its fields, on Chrome. A field takes the place of its
//! form's property of its name: in `<form><input name=childNodes>`,
//! `form.childNodes` is the input, in the server's world too. A snippet that
//! read one took a field for what the form is or holds: `audit_page` named
//! another element (#410), and, with other names, `snapshot` left out what was
//! in the form, `inspect_dom` failed, and `capture_screenshot` went from a field
//! to its form and back for ever, which hung the tab (#462).
//!
//! The property is still on the form's prototypes, where `js::NATIVE` reads it.
//! Each snippet is made to do so as it goes out (`own_world::outgoing`), and not
//! where it is written, as any of its hundreds of reads may be of a form, and so
//! may those of the next one. `tests/differential/form_names_matrix.py` tries
//! every property a form has. Firefox needs none of this: what a sandbox reads
//! of a page is the browser's own.

use crate::util::js::native;
use oxc_allocator::Allocator;
use oxc_ast::ast::{ChainExpression, Expression, NewExpression, StaticMemberExpression};
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType, Span};

/// What a rewritten snippet opens with.
const OPEN: &str = "(bcmPast => (";

/// What it ends with: `bcmPast(x)`, what it is given, and of a form one whose
/// properties are the browser's, to read and to set. The tag tells a form of any
/// window, and a window of another origin may be asked for it. The line break ends
/// a comment.
const CLOSE: &str = concat!(
    "\n))((() => { ",
    native!(),
    " const tag = Symbol.toStringTag, past = { get: native, set: (form, name, value) => \
     Reflect.set(Object.getPrototypeOf(form), name, value, form) }; \
     return x => typeof x === 'object' && x && x[tag] === 'HTMLFormElement' ? new Proxy(x, past) : x; })())"
);

/// How each read opens: `x.name` is written `bcmPast(x).name`.
const PAST: &str = "bcmPast(";

/// What boxes and lists have, which some snippets read millions of times
/// (`audit_page` compares each target with every other): with these it took twice as
/// long. Of them a form has a `length`, its number of fields, which no snippet asks for.
const MEASURES: [&str; 8] = [
    "bottom", "height", "left", "length", "rect", "right", "top", "width",
];

/// How V8 tells a read in what it throws: `bcmPast(...).focus is not a function`,
/// `bcmPast.children is not iterable`.
const THROWN: [&str; 2] = ["bcmPast(...)", "bcmPast"];

/// `thrown`, what a snippet threw, without what this module put in it.
pub(crate) fn as_thrown(thrown: &str) -> String {
    let [called, named] = THROWN;
    thrown.replace(called, "element").replace(named, "element")
}

/// `code`, a snippet or the function of a `Runtime.callFunctionOn`, reading a
/// form past its fields. `None` when it reads nothing, or is no expression.
pub(crate) fn past_fields(code: &str) -> Option<String> {
    let source = format!("({code}\n)");
    let mut reads = Reads::default();
    visit(&source, &mut reads).filter(|()| !reads.0.is_empty())?;
    let mut marks = Vec::with_capacity(reads.0.len() * 2);
    for read in reads.0 {
        marks.push((usize::try_from(read.start).ok()?, PAST));
        marks.push((usize::try_from(read.end).ok()?, ")"));
    }
    marks.sort_by_key(|(at, _)| *at);
    let end = source.len().checked_sub(2)?;
    let (mut out, mut from) = (String::from(OPEN), 1);
    for (at, mark) in marks {
        out.push_str(source.get(from..at)?);
        out.push_str(mark);
        from = at;
    }
    out.push_str(source.get(from..end)?);
    out.push_str(CLOSE);
    Some(out)
}

/// Shows `visitor` the program that `source` is, if it is one. The snippets are
/// the server's, so the parser needs no stack of its own for them
/// (`top_level_await`): what comes from the agent or the page is in strings.
fn visit<V: for<'a> Visit<'a>>(source: &str, visitor: &mut V) -> Option<()> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::script()).parse();
    let read = !parsed.fatal_error && !parsed.diagnostics.has_errors();
    read.then(|| visitor.visit_program(&parsed.program))
}

/// The places of what a property is read of, by its name, and may be a form.
#[derive(Default)]
struct Reads(Vec<Span>);

impl<'a> Visit<'a> for Reads {
    fn visit_static_member_expression(&mut self, it: &StaticMemberExpression<'a>) {
        let no_form = match it.object.without_parentheses() {
            // `Math`, `Object`, `Symbol`
            Expression::Identifier(id) => id.name.starts_with(|c: char| c.is_ascii_uppercase()),
            Expression::ObjectExpression(_) | Expression::Super(_) => true,
            _ => false,
        };
        if !no_form && !MEASURES.contains(&it.property.name.as_str()) {
            self.0.push(it.object.span());
        }
        walk::walk_static_member_expression(self, it);
    }

    /// `new win.Event('x')` would call what is put around `win`.
    fn visit_new_expression(&mut self, it: &NewExpression<'a>) {
        self.visit_arguments(&it.arguments);
    }

    /// `a?.b.c` stops at `a`, and would not with `a?.b` between parentheses. No snippet
    /// reads a form in one.
    fn visit_chain_expression(&mut self, _: &ChainExpression<'a>) {}
}

/// The code that `sent`, which [`past_fields`] gave, was before.
#[cfg(test)]
pub(crate) fn as_written(sent: &str) -> Option<String> {
    use oxc_ast::ast::CallExpression;

    /// The places of what [`past_fields`] added.
    #[derive(Default)]
    struct Added(Vec<Span>);

    impl<'a> Visit<'a> for Added {
        fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
            let past = matches!(&it.callee, Expression::Identifier(id) if id.name == "bcmPast");
            if let Some(read) = it.arguments.first().filter(|_| past) {
                self.0.push(Span::new(it.span.start, read.span().start));
                self.0.push(Span::new(read.span().end, it.span.end));
            }
            walk::walk_call_expression(self, it);
        }
    }

    let code = sent.strip_prefix(OPEN)?.strip_suffix(CLOSE)?;
    let source = format!("({code}\n)");
    let mut added = Added::default();
    visit(&source, &mut added)?;
    added.0.sort_by_key(|span| std::cmp::Reverse(span.start));
    let mut written = source.clone();
    for span in added.0 {
        written.replace_range(span.start as usize..span.end as usize, "");
    }
    Some(written[1..written.len() - 2].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #462: each read of what may be a form goes past its fields, whatever it
    /// is read of, and nothing else changes: not what a string or an expression
    /// holds, nor what no form is or has.
    #[test]
    fn a_form_is_read_past_its_fields() {
        // Given snippets, and what they are to be
        for (code, rewritten) in [
            (
                "node.parentElement.matches('a.b')",
                "bcmPast(bcmPast(node).parentElement).matches('a.b')",
            ),
            (
                "el => el.checkVisibility ? el.checkVisibility() : 1",
                "el => bcmPast(el).checkVisibility ? bcmPast(el).checkVisibility() : 1",
            ),
            (
                "native(doc, 'body').id || (a || b).id",
                "bcmPast(native(doc, 'body')).id || bcmPast((a || b)).id",
            ),
            (
                "function () { this.focus(); }",
                "function () { bcmPast(this).focus(); }",
            ),
            (
                "`${el.id} el.id` + /el.id/.test(x[a.b])",
                "`${bcmPast(el).id} el.id` + bcmPast(/el.id/).test(x[bcmPast(a).b])",
            ),
            ("new win.Event(el.type)", "new win.Event(bcmPast(el).type)"),
            ("el.x = a.b", "bcmPast(el).x = bcmPast(a).b"),
            (
                "Math.max(r.left, list.length, a.b) // the end",
                "Math.max(r.left, list.length, bcmPast(a).b) // the end",
            ),
            (
                "({ __proto__: p.q, read() { return super.x; } }).read",
                "({ __proto__: bcmPast(p).q, read() { return super.x; } }).read",
            ),
            ("frame?.a.b + c.d", "frame?.a.b + bcmPast(c).d"),
        ] {
            // When a snippet goes out
            let sent = past_fields(code).unwrap();
            // Then it reads so, and is told from what it was
            assert_eq!(sent, format!("{OPEN}{rewritten}{CLOSE}"));
            assert_eq!(as_written(&sent).unwrap(), code);
        }
        // And one without such a read, or that is no expression, is left alone
        for code in [
            "innerWidth",
            "list.length",
            "const a = b.c;",
            "a.b; c",
            "a.b c",
        ] {
            assert_eq!(past_fields(code), None, "{code}");
        }
    }

    /// #462: what a snippet throws names the element, as V8 does not once the read of
    /// it is rewritten (an XML element has no `focus`).
    #[test]
    fn what_a_snippet_throws_names_the_element() {
        for (thrown, told) in [
            (
                "bcmPast(...).focus is not a function",
                "element.focus is not a function",
            ),
            ("bcmPast.x is not iterable", "element.x is not iterable"),
        ] {
            let thrown = format!("TypeError: {thrown}\n    at <anonymous>:1:9");
            let details = serde_json::json!({"exception": {"description": thrown}});
            let outcome = crate::handler::snippet_outcome(serde_json::json!({
                "exceptionDetails": details
            }));
            let error = outcome.unwrap_err().to_string();
            assert_eq!(error, format!("TypeError: {told}"));
        }
    }

    /// #462: every snippet is an expression that can be rewritten, and the
    /// parser needs little of the stack for the deepest: one that overflowed
    /// would end the server.
    #[test]
    fn every_snippet_is_rewritten() {
        // Given the snippets, and a stack of a quarter of a worker's
        let snippets = crate::util::js::tests::snippets();
        let small = std::thread::Builder::new().stack_size(512 << 10);
        // When each goes out
        let rewriting = small.spawn(move || {
            for snippet in snippets {
                let sent = past_fields(&snippet).unwrap_or_else(|| panic!("{snippet}"));
                // Then it reads past the fields, and only that changed
                assert!(sent.matches(PAST).count() > 3, "{sent}");
                assert_eq!(as_written(&sent).unwrap(), snippet);
            }
        });
        rewriting.unwrap().join().unwrap();
    }
}
