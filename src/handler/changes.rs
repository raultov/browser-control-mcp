//! `report_changes` (#312): what `click_element` and `hover` list of the
//! page's outline when asked to: the lines that changed while the action
//! ran and the page settled, so a menu that opened or a message that
//! appeared shows without a `snapshot` call. The outline is read before
//! the action and after it, without the fields' values
//! (`util::outline::changes_read`: a reply lists lines of the page, and
//! never echoes a value), and the two reads are compared line by line,
//! refs left out (an element the page rendered again gets another). The
//! lines are what changed during the call, whatever changed them (a timer
//! of the page's too). Only the top document is read, with its open
//! shadow roots and same-origin iframes: not the frames of another origin,
//! nor closed shadow roots.

use crate::backend::BrowserKind;
use crate::handler::frames::TabRefs;
use crate::handler::{McpHandler, TargetArgs, debugging, registry};
use crate::util::outline::CHANGES_MAX_CHARS;
use rust_mcp_sdk::schema::CallToolRequestParams;
use serde_json::Value;
use std::borrow::Cow;
use std::time::Duration;

/// Most changed lines a reply lists: past them the agent takes a snapshot.
const MAX_LINES: usize = 20;

/// Most characters of changed lines a reply lists.
const MAX_CHARS: usize = 2_000;

/// How long one read of the outline may take: the call holds the
/// instance's mouse and keyboard meanwhile, and the actions queued behind
/// it wait.
const READ_LIMIT: Duration = Duration::from_millis(1500);

/// Most pairs of lines the comparison aligns (the changed stretch of one
/// read times the other's): beyond them the changes are too many to list.
const MAX_ALIGNED: usize = 250_000;

/// How the block a reply adds starts. It does not say the action caused
/// the changes: a timer of the page's changes it too.
const HEAD: &str = "Outline changes observed during this call";

/// One read of the page's outline (`util::outline::changes_read`).
#[derive(Debug, Default, PartialEq, serde::Deserialize)]
pub(crate) struct Outline {
    /// Whether an earlier read marked the document: `false` in the
    /// document a navigation loaded.
    same: bool,
    lines: Vec<String>,
    truncated: bool,
}

/// The outline of a tab's page before an action that reports its changes.
pub(crate) struct Watch {
    ids: TargetArgs,
    /// `None`: it could not be read.
    before: Option<Outline>,
}

/// Reads the outline of the page `params` address when the call asks for
/// its changes (`report_changes: true`); `None` when it does not, and the
/// call then pays nothing. Fails, for the call not to act, when that read
/// paused the page in code of the page's that it runs (a getter, #463): Chrome
/// drops an input sent then, and Firefox finds no element at any point.
pub(crate) async fn watch(
    handler: &McpHandler,
    browser: BrowserKind,
    params: &CallToolRequestParams,
) -> Result<Option<Watch>, String> {
    let argument = |key: &str| params.arguments.as_ref()?.get(key);
    if argument("report_changes").and_then(Value::as_bool) != Some(true) {
        return Ok(None);
    }
    let id = |key: &str| argument(key)?.as_str().map(str::to_string);
    let ids = TargetArgs {
        instance_id: id("instance_id"),
        tab_id: id("tab_id"),
    };
    let before = read(handler, browser, &ids).await;
    match registry::paused_at(handler, browser, &ids).await {
        Some(paused) => Err(debugging::paused_outline(&params.name, &paused)),
        None => Ok(Some(Watch { ids, before })),
    }
}

impl Watch {
    /// Reads the outline again, the action done and the page settled: the
    /// block the reply adds ([`block`]). A first read that failed or was
    /// cut is compared with nothing: the page is not read again. What blocks
    /// the page is named when it was this read that met it, in code of the
    /// page's that it runs (#463): the reply says what the action met.
    pub(crate) async fn changes(self, handler: &McpHandler, browser: BrowserKind) -> String {
        let blocker = || registry::tab_blocker(handler, browser, &self.ids);
        let told = blocker().await.is_some();
        let after = match &self.before {
            Some(before) if !before.truncated => read(handler, browser, &self.ids).await,
            _ => None,
        };
        let met = match after {
            None if !told => blocker().await,
            _ => None,
        };
        match met {
            Some(met) => format!("{HEAD}: not compared. {met}"),
            None => block(self.before.as_ref(), after.as_ref()),
        }
    }
}

/// The outline of the page of the tab `ids` address; `None` when the page
/// does not answer within [`READ_LIMIT`]: a dialog or a debugger pause
/// blocks it, or its tab closed, or is on its way to another page (Chrome).
async fn read(handler: &McpHandler, browser: BrowserKind, ids: &TargetArgs) -> Option<Outline> {
    let value = match browser {
        BrowserKind::Chrome => chrome_read(handler, ids).await,
        BrowserKind::Firefox => firefox_read(handler, ids).await,
    }?;
    serde_json::from_value(value).ok()
}

/// [`read`] on Chrome. The refs it gives follow the tab's numbering
/// (`TabRefs`), as a snapshot's.
async fn chrome_read(handler: &McpHandler, ids: &TargetArgs) -> Option<Value> {
    let session = handler.session(ids.instance_id.clone()).await.ok()?;
    let target = session.target(ids.tab_id.clone()).await.ok()?;
    if target.paused().await.is_some() {
        return None;
    }
    let tab = target.page_tab().map(|tab| tab.target_id().to_string());
    let refs = TabRefs::page(&session.frames, tab.as_deref());
    let expression = crate::util::outline::changes_read(refs.floor());
    let reading = crate::handler::cdp_domains::frame_scope::page_outline(&target, &expression);
    let reading = target.reading("report_changes", reading);
    let value = tokio::time::timeout(READ_LIMIT, reading).await.ok()?.ok()?;
    refs.saw(&value);
    Some(value)
}

/// [`read`] on Firefox.
async fn firefox_read(handler: &McpHandler, ids: &TargetArgs) -> Option<Value> {
    use crate::backend::bidi;
    let (session, id, tab) = bidi::tools::target(handler, ids).await.ok()?;
    if bidi::debugger::paused(&session, Some(&id)).await.is_some() {
        return None;
    }
    let refs = TabRefs::page(&session.frames, Some(&id));
    let expression = crate::util::outline::changes_read(refs.floor());
    let reading = bidi::page::run_snippet(&tab.tab, &expression);
    let reading = bidi::debugger::race_pause(&session, &id, reading);
    let value = tokio::time::timeout(READ_LIMIT, reading).await.ok()?;
    let value = value.ok()?.ok()?;
    refs.saw(&value);
    Some(value)
}

/// What a reply adds for the outlines read `before` and `after` an action
/// (`None`: not read): the lines that changed, at most [`MAX_LINES`] and
/// [`MAX_CHARS`], `none`, or why they were not compared (the page does not
/// answer, it navigated, or its outline is cut).
fn block(before: Option<&Outline>, after: Option<&Outline>) -> String {
    let cut = format!(
        "{HEAD}: not compared, the page's outline is over {CHANGES_MAX_CHARS} characters: call snapshot."
    );
    let (before, after) = match (before, after) {
        (Some(before), _) if before.truncated => return cut,
        (Some(before), Some(after)) => (before, after),
        _ => {
            return format!(
                "{HEAD}: not compared, the page does not answer (a dialog or a debugger pause blocks it, or its tab closed or is on its way to another page)."
            );
        }
    };
    if !after.same {
        return format!("{HEAD}: not compared, the page navigated: call snapshot.");
    }
    if after.truncated {
        return cut;
    }
    let Some(lines) = changed(&before.lines, &after.lines) else {
        return format!("{HEAD}: many changes: call snapshot.");
    };
    let chars: usize = lines.iter().map(|line| line.chars().count() + 1).sum();
    match lines.len() {
        0 => format!("{HEAD}: none."),
        count if count > MAX_LINES || chars > MAX_CHARS => {
            format!("{HEAD}: many changes ({count} lines): call snapshot.")
        }
        _ => format!("{HEAD} (+ new, - gone):\n{}", lines.join("\n")),
    }
}

/// `line` without its ref: an element the page rendered again has another.
fn without_ref(line: &str) -> Cow<'_, str> {
    let Some(start) = line.rfind(" [ref=") else {
        return Cow::Borrowed(line);
    };
    match line[start..].find(']') {
        Some(end) => Cow::Owned(format!("{}{}", &line[..start], &line[start + end + 1..])),
        None => Cow::Borrowed(line),
    }
}

/// The lines that differ between two outlines, in the page's order: `- `
/// and a line that is gone (without its ref, which names nothing now), `+ `
/// and a new one (with its ref). Lines are compared without their refs.
/// `None` when the stretches that differ are too long to align
/// ([`MAX_ALIGNED`]).
fn changed(before: &[String], after: &[String]) -> Option<Vec<String>> {
    let old: Vec<Cow<'_, str>> = before.iter().map(|line| without_ref(line)).collect();
    let new: Vec<Cow<'_, str>> = after.iter().map(|line| without_ref(line)).collect();
    let same = |pair: &(&Cow<'_, str>, &Cow<'_, str>)| pair.0 == pair.1;
    let head = old.iter().zip(&new).take_while(same).count();
    let tails = old[head..].iter().rev().zip(new[head..].iter().rev());
    let tail = tails.take_while(same).count();
    let (old, new) = (&old[head..old.len() - tail], &new[head..new.len() - tail]);
    if old.len().saturating_mul(new.len()) > MAX_ALIGNED {
        return None;
    }
    // The longest common subsequence's length from each pair of places on.
    let mut common = vec![vec![0u32; new.len() + 1]; old.len() + 1];
    for (i, was) in old.iter().enumerate().rev() {
        for (j, is) in new.iter().enumerate().rev() {
            common[i][j] = match was == is {
                true => common[i + 1][j + 1] + 1,
                false => common[i + 1][j].max(common[i][j + 1]),
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut lines = Vec::new();
    while i < old.len() || j < new.len() {
        if i < old.len() && j < new.len() && old[i] == new[j] {
            (i, j) = (i + 1, j + 1);
        } else if i < old.len() && (j == new.len() || common[i + 1][j] >= common[i][j + 1]) {
            lines.push(format!("- {}", old[i]));
            i += 1;
        } else {
            lines.push(format!("+ {}", after[head + j]));
            j += 1;
        }
    }
    Some(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outline(lines: &[&str]) -> Outline {
        Outline {
            same: true,
            lines: lines.iter().map(|line| (*line).to_string()).collect(),
            truncated: false,
        }
    }

    /// #312: a menu a click opened is listed with its new lines and their
    /// refs, in the page's order, under a label that does not say the
    /// click caused them; an element rendered again (the same line,
    /// another ref) is no change; a line that is gone is listed without
    /// its ref.
    #[test]
    fn the_lines_that_changed_are_listed() {
        // Given the outline before a click, and after it opened a menu
        let before = outline(&[
            "- button \"Options\" [ref=e1]",
            "- text: Draft saved",
            "- link \"Help\" [ref=e2]",
        ]);
        let after = outline(&[
            "- button \"Options\" [expanded] [ref=e1]",
            "- menu [ref=e5]",
            "  - menuitem \"Rename\" [ref=e6]",
            "- link \"Help\" [ref=e9]",
        ]);
        // When they are compared
        let block = block(Some(&before), Some(&after));
        // Then the reply lists what is gone and what is new
        assert_eq!(
            block,
            "Outline changes observed during this call (+ new, - gone):\n\
             - - button \"Options\"\n\
             - - text: Draft saved\n\
             + - button \"Options\" [expanded] [ref=e1]\n\
             + - menu [ref=e5]\n\
             +   - menuitem \"Rename\" [ref=e6]"
        );
    }

    /// #312: nothing changed says so, so a call that asked can tell it
    /// from one that could not compare; too many changes point to
    /// snapshot instead of flooding the reply.
    #[test]
    fn no_change_and_many_changes_are_said() {
        let page = outline(&["- button \"Go\" [ref=e1]"]);
        let again = outline(&["- button \"Go\" [ref=e7]"]);
        assert_eq!(
            block(Some(&page), Some(&again)),
            "Outline changes observed during this call: none."
        );
        let rows: Vec<String> = (0..30)
            .map(|n| format!("- row \"R{n}\" [ref=e{n}]"))
            .collect();
        let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
        assert_eq!(
            block(Some(&page), Some(&outline(&rows))),
            "Outline changes observed during this call: many changes (31 lines): call snapshot."
        );
        let long = "x".repeat(MAX_CHARS);
        let wide = outline(&["- button \"Go\" [ref=e1]", &long]);
        assert!(block(Some(&page), Some(&wide)).contains("many changes (1 lines)"));
    }

    /// #312: the outlines are not compared when the page navigated (the
    /// document read after is not the one read before), when either is
    /// cut, or when the page does not answer (a dialog the action opened).
    #[test]
    fn what_cannot_be_compared_is_said() {
        let page = outline(&["- button \"Go\" [ref=e1]"]);
        let other = Outline {
            same: false,
            ..outline(&["- heading \"Next\" [ref=e2]"])
        };
        assert_eq!(
            block(Some(&page), Some(&other)),
            "Outline changes observed during this call: not compared, the page navigated: call snapshot."
        );
        let cut = Outline {
            truncated: true,
            ..outline(&["- button \"Go\" [ref=e1]"])
        };
        assert!(block(Some(&cut), None).contains("is over 500000 characters"));
        assert!(block(Some(&page), Some(&cut)).contains("is over 500000 characters"));
        assert!(block(Some(&page), None).contains("not compared, the page does not answer"));
        assert!(block(None, Some(&page)).contains("not compared, the page does not answer"));
    }

    /// #312: only the stretch that differs is aligned; one too long on
    /// both sides is not, and counts as many changes.
    #[test]
    fn long_stretches_are_not_aligned() {
        let lines = |prefix: &str, count: usize| -> Vec<String> {
            (0..count).map(|n| format!("- text: {prefix}{n}")).collect()
        };
        assert_eq!(changed(&lines("a", 600), &lines("b", 600)), None);
        // A long page with one line more is aligned in its changed stretch
        let (before, mut after) = (lines("a", 5000), lines("a", 5000));
        after.insert(2500, "- alert \"Saved\" [ref=e1]".into());
        assert_eq!(
            changed(&before, &after),
            Some(vec!["+ - alert \"Saved\" [ref=e1]".to_string()])
        );
    }

    /// #312: only a call that asks for the changes reads the outline.
    #[tokio::test]
    async fn only_an_asking_call_reads_the_outline() {
        use crate::handler::cdp_domains::tests::{call, mock_handler, spawn_recording_mock};
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        for arguments in [
            serde_json::json!({"selector": "#b"}),
            serde_json::json!({"selector": "#b", "report_changes": false}),
        ] {
            let params = call("click_element", arguments);
            let watched = watch(&handler, BrowserKind::Chrome, &params).await;
            assert!(matches!(watched, Ok(None)));
        }
        assert!(mock.commands_named("Runtime.evaluate").is_empty());
    }
}
