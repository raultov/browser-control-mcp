//! The text of a console call as Chrome's console gives it (#344): a first
//! argument that is a string is a format, its specifiers substituted as
//! DevTools does (`ConsoleFormat.ts`, `format`), then the arguments it
//! left, each as the console shows it. One rule for every feed: Chrome
//! reports the call as made, V8 having already converted the arguments of
//! `%s`, `%d`, `%i` and `%f` (`String`, `parseInt`, `parseFloat`); Firefox
//! substitutes the call itself and reports what its own console leaves
//! (`%%` in a call without other arguments, a `%s` a value brought in),
//! which reads again as on Chrome.

/// One argument of a console call as the format reads it.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Arg {
    /// The argument as the console shows it after the format: a string as
    /// it is, an object previewed, anything else by its description.
    pub(crate) shown: String,
    /// A string argument's text: the format when it comes first; `%o`
    /// quotes it.
    pub(crate) string: Option<String>,
    /// What `%s` and `%O` print: the value's description (a string's text,
    /// an object by its class, `Object`).
    pub(crate) description: String,
    /// A number argument's value, what `%d`, `%i` and `%f` print (anything
    /// else prints `NaN`).
    pub(crate) number: Option<f64>,
}

/// The value of a number the protocols hand over as text (`NaN`, `-0`,
/// `Infinity`, `-Infinity`).
pub(crate) fn special_number(text: &str) -> Option<f64> {
    match text {
        "NaN" => Some(f64::NAN),
        "-0" => Some(-0.0),
        "Infinity" => Some(f64::INFINITY),
        "-Infinity" => Some(f64::NEG_INFINITY),
        _ => None,
    }
}

/// The text of a call with `args`: the format substituted and the
/// arguments it did not use after it, one space apart; without a format
/// (the first is no string), the arguments one space apart.
pub(crate) fn call_text(args: &[Arg]) -> String {
    let Some((first, rest)) = args.split_first() else {
        return String::new();
    };
    let Some(format) = first.string.as_deref() else {
        return joined(args);
    };
    let (mut text, used) = substitute(format, rest);
    let left = rest.get(used..).unwrap_or_default();
    if !left.is_empty() {
        text.push(' ');
        text.push_str(&joined(left));
    }
    text
}

/// The arguments as the console shows them, one space apart, no format
/// read (`console.dir`, `console.table`).
pub(crate) fn joined(args: &[Arg]) -> String {
    let shown: Vec<&str> = args.iter().map(|arg| arg.shown.as_str()).collect();
    shown.join(" ")
}

/// Most bytes the substitution moves before it stops: each `%s` reads its
/// value again in front of the rest of the format, and a page's call with
/// thousands of them must not hold the server. Past it the rest of the
/// format is kept as written; a message keeps 10 000 characters anyway.
const WORK: usize = 1 << 20;

/// `format` with its specifiers substituted by `args` in order, and how
/// many of them it used.
fn substitute(format: &str, args: &[Arg]) -> (String, usize) {
    let mut format = format.to_string();
    let (mut out, mut used, mut at, mut work) = (String::new(), 0, 0, 0);
    while let Some((start, end, spec)) = next_spec(&format, at).filter(|_| work < WORK) {
        out.push_str(&format[at..start]);
        at = end;
        match step(spec, args.get(used)) {
            Step::Verbatim => out.push_str(&format[start..end]),
            Step::Written(text, consumed) => {
                out.push_str(&text);
                used += usize::from(consumed);
            }
            Step::Read(text) => {
                used += 1;
                if !text.is_empty() {
                    work += text.len() + format.len() - end;
                    format = text + &format[end..];
                    at = 0;
                }
            }
        }
    }
    out.push_str(&format[at..]);
    (out, used)
}

/// A specifier of a format: `%` and its letter, or a terminal's colour
/// sequence (`ESC [ 31 m`), which the console turns into a style.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Spec {
    Percent(u8),
    Colour,
}

/// The first specifier of `format` from `from`: where it starts and ends.
fn next_spec(format: &str, from: usize) -> Option<(usize, usize, Spec)> {
    let mut at = from;
    loop {
        let start = at + format.get(at..)?.find(['%', '\u{1b}'])?;
        if let Some(found) = spec_at(format.as_bytes(), start) {
            return Some(found);
        }
        at = start + 1;
    }
}

/// The specifier starting at byte `start` of `format`, if one does
/// (`%` before a letter DevTools reads, or a colour sequence).
fn spec_at(format: &[u8], start: usize) -> Option<(usize, usize, Spec)> {
    match format.get(start..)? {
        [b'%', letter, ..] if b"%_Oocsdfi".contains(letter) => {
            Some((start, start + 2, Spec::Percent(*letter)))
        }
        [0x1b, b'[', tail @ ..] => {
            let codes = tail
                .iter()
                .take_while(|b| b.is_ascii_digit() || **b == b';')
                .count();
            (tail.get(codes) == Some(&b'm')).then_some((start, start + 3 + codes, Spec::Colour))
        }
        _ => None,
    }
}

/// What a specifier becomes.
enum Step {
    /// It stays as written: no argument is left for it.
    Verbatim,
    /// Text written as it is (`%%`, a style, an object), and whether it
    /// used an argument.
    Written(String, bool),
    /// An argument's text (`%s`, a number), read again as part of the
    /// format, as DevTools does.
    Read(String),
}

fn step(spec: Spec, arg: Option<&Arg>) -> Step {
    match (spec, arg) {
        (Spec::Colour, _) => Step::Written(String::new(), false),
        (Spec::Percent(b'%'), _) => Step::Written("%".to_string(), false),
        (Spec::Percent(_), None) => Step::Verbatim,
        (Spec::Percent(letter), Some(arg)) => with_argument(letter, arg),
    }
}

fn with_argument(letter: u8, arg: &Arg) -> Step {
    let number = arg.number.unwrap_or(f64::NAN);
    match letter {
        b's' => Step::Read(arg.description.clone()),
        b'd' | b'i' => Step::Read(js_number(number.floor())),
        b'f' => Step::Read(js_number(number)),
        b'o' => Step::Written(optimal(arg), true),
        b'O' => Step::Written(arg.description.clone(), true),
        // `%c` (a style) and `%_` print nothing.
        _ => Step::Written(String::new(), true),
    }
}

/// What `%o` prints: a string as a JavaScript literal, anything else as
/// the console shows it.
fn optimal(arg: &Arg) -> String {
    match &arg.string {
        Some(text) => js_literal(text),
        None => arg.shown.clone(),
    }
}

/// A string as DevTools quotes it: in single quotes, else in double
/// quotes or backticks when it holds the others, its backslashes and
/// control characters escaped.
fn js_literal(text: &str) -> String {
    let quote = match (text.contains('\''), text.contains('"')) {
        (false, _) => '\'',
        (true, false) => '"',
        (true, true) if !text.contains('`') && !text.contains("${") => '`',
        (true, true) => '\'',
    };
    let mut out = String::from(quote);
    for c in text.chars() {
        out.push_str(&escaped(c, quote));
    }
    out.push(quote);
    out
}

/// A character of a string quoted in `quote`, as DevTools escapes it.
fn escaped(c: char, quote: char) -> String {
    match c {
        '\\' => "\\\\".to_string(),
        '\'' if quote == '\'' => "\\'".to_string(),
        '\u{8}' => "\\b".to_string(),
        '\u{c}' => "\\f".to_string(),
        '\n' => "\\n".to_string(),
        '\r' => "\\r".to_string(),
        '\t' => "\\t".to_string(),
        '\u{b}' => "\\v".to_string(),
        c if c.is_control() && u32::from(c) <= 0xFF => format!("\\x{:02X}", u32::from(c)),
        c if c.is_control() => format!("\\u{:04X}", u32::from(c)),
        c => c.to_string(),
    }
}

/// A number as JavaScript's `String` writes it: `NaN`, `Infinity`, `0`
/// for `-0`, a whole number without a point, and the exponent form below
/// 1e-6 and from 1e21.
pub(crate) fn js_number(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        let sign = if value < 0.0 { "-" } else { "" };
        return format!("{sign}Infinity");
    }
    if value == 0.0 {
        return "0".to_string();
    }
    // The shortest digits that read back as the value, and the exponent.
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let point = exponent.parse::<i32>().unwrap_or(0) + 1;
    let sign = if value < 0.0 { "-" } else { "" };
    format!("{sign}{}", placed(&digits, point))
}

/// `digits` with the decimal point after the first `point` of them, as
/// JavaScript's `Number::toString` places it.
fn placed(digits: &str, point: i32) -> String {
    let count = i32::try_from(digits.len()).unwrap_or(i32::MAX);
    let zeros = |n: i32| "0".repeat(usize::try_from(n).unwrap_or(0));
    match point {
        p if count <= p && p <= 21 => format!("{digits}{}", zeros(p - count)),
        p if 0 < p && p <= 21 => {
            let (whole, fraction) = digits.split_at(usize::try_from(p).unwrap_or(0));
            format!("{whole}.{fraction}")
        }
        p if -6 < p && p <= 0 => format!("0.{}{digits}", zeros(-p)),
        p => {
            let (first, rest) = digits.split_at(1);
            let fraction = if rest.is_empty() {
                String::new()
            } else {
                format!(".{rest}")
            };
            let sign = if p - 1 < 0 { '-' } else { '+' };
            format!("{first}{fraction}e{sign}{}", (p - 1).abs())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn string(text: &str) -> Arg {
        Arg {
            shown: text.to_string(),
            string: Some(text.to_string()),
            description: text.to_string(),
            number: None,
        }
    }

    fn number(value: f64) -> Arg {
        Arg {
            shown: js_number(value),
            string: None,
            description: js_number(value),
            number: Some(value),
        }
    }

    fn object(preview: &str, class: &str) -> Arg {
        Arg {
            shown: preview.to_string(),
            string: None,
            description: class.to_string(),
            number: None,
        }
    }

    fn text(args: &[Arg]) -> String {
        call_text(args)
    }

    /// #344: the specifiers of a format are substituted as Chrome's
    /// console does, the arguments left after it.
    #[test]
    fn a_format_is_substituted_as_chrome_does() {
        // Given the calls of the issue, as Chrome reports them (V8 has
        // converted the arguments: 7.9 for %i is 7)
        let s = string;
        let rows = [
            (
                vec![s("%s is %d years"), s("Bob"), number(42.0)],
                "Bob is 42 years",
            ),
            (vec![s("%cstyled"), s("color:red")], "styled"),
            (vec![s("pct %% done %i"), number(7.0)], "pct % done 7"),
            (
                vec![s("obj %o end"), object("{a: 1}", "Object")],
                "obj {a: 1} end",
            ),
            (
                vec![s("obj %O end"), object("{a: 1}", "Object")],
                "obj Object end",
            ),
            (vec![s("%f|%d"), number(1.5), number(-7.5)], "1.5|-8"),
            (vec![s("%d"), s("x")], "NaN"),
            (vec![s("%o"), s("str")], "'str'"),
            (vec![s("%_%s"), s("hidden"), s("shown")], "shown"),
        ];
        for (args, expected) in rows {
            // Then each reads as Chrome's console shows it
            assert_eq!(text(&args), expected, "{args:?}");
        }
    }

    /// #344: what the format does not use follows it; a specifier without
    /// an argument, or one DevTools does not read, stays as written.
    #[test]
    fn what_the_format_leaves_stays_as_written() {
        let s = string;
        let rows = [
            (vec![s("100%%")], "100%"),
            (vec![s("%x %s"), s("a")], "%x a"),
            (vec![s("%s and %s"), s("one")], "one and %s"),
            (vec![s("x"), number(1.0), s("y")], "x 1 y"),
            (vec![s("%c"), s("color:red"), s("x")], " x"),
            (vec![s("ends with %")], "ends with %"),
            (vec![number(1.0), s("%s")], "1 %s"),
            (vec![s("a\u{1b}[31mred\u{1b}[0m b")], "ared b"),
            (vec![s("\u{1b}[1;38;2;0;0;0mx\u{1b}[q")], "x\u{1b}[q"),
            (vec![], ""),
        ];
        for (args, expected) in rows {
            assert_eq!(text(&args), expected, "{args:?}");
        }
    }

    /// #344: a value `%s` brings in is read again, as DevTools reads it,
    /// so its specifiers take the next arguments.
    #[test]
    fn a_substituted_value_is_read_again() {
        let s = string;
        assert_eq!(text(&[s("%s"), s("%d"), number(5.0)]), "5");
        assert_eq!(text(&[s("%s!"), s("%%")]), "%!");
    }

    /// #344: a format with more substitutions than the work allowed keeps
    /// the rest as written instead of holding the server.
    #[test]
    fn a_huge_format_is_bounded() {
        // Given a format of 2 000 `%s` with as many values, each `%s`
        let format = "%s".repeat(2_000) + &"x".repeat(10_000);
        let mut args = vec![string(&format)];
        args.extend((0..2_000).map(|_| string("%s")));
        // When it is substituted
        let started = std::time::Instant::now();
        let out = text(&args);
        // Then it ends at once, with the text that follows the specifiers
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        assert!(out.contains("xxxx"), "{}", out.len());
    }

    /// Numbers read as JavaScript writes them.
    #[test]
    fn numbers_are_written_as_javascript_does() {
        let rows = [
            (0.0, "0"),
            (-0.0, "0"),
            (42.0, "42"),
            (-7.0, "-7"),
            (1.5, "1.5"),
            (0.1, "0.1"),
            (1e21, "1e+21"),
            (123_456_789_012_345_680_000.0, "123456789012345680000"),
            (1e-7, "1e-7"),
            (0.000_001_5, "0.0000015"),
            (2.5e-8, "2.5e-8"),
            (f64::NAN, "NaN"),
            (f64::NEG_INFINITY, "-Infinity"),
        ];
        for (value, expected) in rows {
            assert_eq!(js_number(value), expected, "{value}");
        }
    }

    /// `%o` quotes a string as DevTools does.
    #[test]
    fn strings_are_quoted_as_devtools_does() {
        assert_eq!(js_literal("a"), "'a'");
        assert_eq!(js_literal("it's"), "\"it's\"");
        assert_eq!(js_literal("'\""), "`'\"`");
        assert_eq!(js_literal("'\"`"), "'\\'\"`'");
        assert_eq!(js_literal("a\\b\nc"), "'a\\\\b\\nc'");
        assert_eq!(js_literal("\u{1b}[0m"), "'\\x1B[0m'");
    }
}
