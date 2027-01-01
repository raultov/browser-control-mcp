use super::click_element::move_mouse;
use super::gesture::{self, MOUSE};
use crate::handler::McpHandler;
use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::interruption::Interruption;
use rust_mcp_sdk::{
    macros,
    schema::{CallToolError, CallToolRequestParams, CallToolResult},
};
use serde_json::{Value, json};

#[macros::mcp_tool(
    name = "drag",
    description = "Drags an element onto another with the mouse (sortable lists, boards, sliders, HTML5 drag and drop): presses on 'from', moves in steps to the centre of 'to', which must be in the viewport, and releases."
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct DragTool {
    /// Default: 'default'.
    pub instance_id: Option<String>,
    /// Default: the active tab.
    pub tab_id: Option<String>,
    /// Element to drag (a ref or CSS).
    pub from: String,
    /// Element to drop onto.
    pub to: String,
}

/// Mouse moves between the press and the release: libraries start a drag
/// only after the pointer travelled a few pixels, and some track every move.
pub(crate) const DRAG_STEPS: u32 = 10;

/// The pause between two moves of a drag, and over the target before the
/// release: sortable lists animate each reordering (SortableJS: 150 ms)
/// and only react to the moves that come after it, as a hand's would.
pub(crate) const DRAG_STEP_PAUSE: std::time::Duration = std::time::Duration::from_millis(40);

/// The viewport points from `start` to `end` the mouse passes through, the
/// last one `end`.
pub(crate) fn drag_path(start: (f64, f64), end: (f64, f64)) -> Vec<(f64, f64)> {
    (1..=DRAG_STEPS)
        .map(|step| {
            let part = f64::from(step) / f64::from(DRAG_STEPS);
            (
                (start.0 + (end.0 - start.0) * part).round(),
                (start.1 + (end.1 - start.1) * part).round(),
            )
        })
        .collect()
}

/// How far the mouse is from the press, in CSS pixels, when a browser has
/// started the drag of what it pressed: Firefox starts one past 4 px, or
/// past the desktop's own threshold (8 px on GTK).
const DRAG_THRESHOLD: f64 = 10.0;

/// The viewport points a held mouse moves to, one after the other.
type Moves<'a> = &'a [(f64, f64)];

/// `path` from `start`, as [`drag_path`] gives it, in two: the moves that
/// take the mouse [`DRAG_THRESHOLD`] away, at least one, and the rest,
/// at least the last point (again, when the whole path is shorter).
/// Whether the page has a drag of its own is known between them: with one
/// move alone, a tenth of a short path, the drag started after the look
/// for it, and dropped nothing (#407).
pub(crate) fn past_threshold(path: Moves<'_>, start: (f64, f64)) -> (Moves<'_>, Moves<'_>) {
    let away = |&(x, y): &(f64, f64)| (x - start.0).hypot(y - start.1) >= DRAG_THRESHOLD;
    let last = path.len().saturating_sub(1);
    let first = path.iter().position(away).unwrap_or(last);
    let sent = path.len().min(first + 1);
    (&path[..sent], &path[sent.min(last)..])
}

/// What blocked the page during a drag (a dialog one of its handlers
/// opened, a pause), and how far the drag got.
#[derive(Debug)]
pub(crate) enum DragBlocked {
    /// Before the button went down.
    Unpressed(Interruption),
    /// Before the drop, the mouse at this point: the rest of the drag was
    /// not sent, and the button goes up there once the page runs again.
    Stopped((f64, f64), Interruption),
    /// Once the drop was sent (the release, or Firefox's replayed drop):
    /// the drop happened, or happens once the page runs again.
    Dropped(Interruption),
}

/// How a drag went.
pub(crate) struct Dragged<'a> {
    pub(crate) start: (f64, f64),
    pub(crate) end: (f64, f64),
    /// How it was made, when it was not real mouse input.
    pub(crate) note: Option<&'a str>,
    /// What blocked the page meanwhile, if anything.
    pub(crate) blocked: Option<DragBlocked>,
}

/// The reply once the element was dropped, with the drag's note, and what
/// blocked the page noted (the drop happened). A drag the page blocked
/// before its drop fails saying where it stopped, if it began.
pub(crate) fn dragged_reply(
    args: &DragTool,
    dragged: Dragged<'_>,
) -> Result<CallToolResult, CallToolError> {
    let (start, end) = (dragged.start, dragged.end);
    let mut text = format!(
        "Dragged '{}' onto '{}', from ({}, {}) to ({}, {}).",
        args.from, args.to, start.0, start.1, end.0, end.1
    );
    if let Some(note) = dragged.note {
        text.push_str("\nNote: ");
        text.push_str(note);
    }
    match dragged.blocked {
        None => {}
        Some(DragBlocked::Dropped(blocked)) => text = blocked.appended_to(&text),
        Some(DragBlocked::Stopped((x, y), blocked)) => {
            return Err(CallToolError::from_message(blocked.after(&format!(
                "The drag of '{}' stopped at ({x}, {y}), before its drop on '{}': the page blocked, and the button goes up there once it runs again",
                args.from, args.to
            ))));
        }
        Some(DragBlocked::Unpressed(blocked)) => {
            return Err(CallToolError::from_message(blocked.after(
                "Nothing was dragged: the page blocked before the button went down",
            )));
        }
    }
    Ok(CallToolResult::text_content(vec![text.into()]))
}

impl DragTool {
    /// Refuses `from` and `to` in different documents (see `frames::one_frame`).
    pub(crate) fn check_frames(&self) -> Result<(), CallToolError> {
        crate::handler::frames::one_frame([self.from.as_str(), self.to.as_str()]).map(|_| ())
    }

    /// The snippet telling whether `from` and `to` are in two documents
    /// of the frame the drag runs in ([`Self::check_documents`]).
    pub(crate) fn documents_check(&self) -> String {
        crate::util::js::in_two_documents(&self.from, &self.to)
    }

    /// Refuses `from` and `to` the page found in two documents (`apart`,
    /// from [`Self::documents_check`]): a same-origin iframe's element,
    /// reached with `>>>`, and the page's are not told apart by their
    /// selectors as a frame of another origin's are (`fN`), and a drag
    /// presses and releases in one document (#256).
    pub(crate) fn check_documents(&self, apart: &serde_json::Value) -> Result<(), CallToolError> {
        if apart != &json!(true) {
            return Ok(());
        }
        Err(CallToolError::from_message(format!(
            "'{}' and '{}' are in different documents (an iframe's and the page's, or two iframes'): a drag presses and releases in one document; nothing was dragged.",
            self.from, self.to
        )))
    }

    /// The viewport point to drop on, from the drop-point snippet
    /// (`util::js::drop_point`), or why there is none. The target is not
    /// scrolled: that could take the element to drag out of view.
    pub(crate) fn drop_point(
        &self,
        measured: &serde_json::Value,
    ) -> Result<(f64, f64), CallToolError> {
        if measured["status"].as_str() == Some("outside") {
            return Err(CallToolError::from_message(format!(
                "Drop target '{}' is outside the viewport once '{}' is in view; nothing was dragged. Scroll so both show, or drag in shorter steps.",
                self.to, self.from
            )));
        }
        super::click_element::click_point(measured, &self.to, "dragged")
    }

    pub async fn handle(
        params: CallToolRequestParams,
        handler: &McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let ids = |a: &Self| (a.instance_id.clone(), a.tab_id.clone());
        let (args, target) =
            crate::handler::args_and_target(params, handler, ids, |a: &Self| Some(a.from.clone()))
                .await?;
        args.check_frames()?;
        let apart = crate::handler::snippet_value(&target, &args.documents_check()).await?;
        args.check_documents(&apart)?;
        let animated = crate::util::js::animations_done();
        crate::handler::page_wait::value(&target, &animated).await?;
        let reached = super::click_element::checked_point(&target, &args.from, "dragged").await?;
        let start = reached.point(&args.from, "dragged")?;
        let expression = crate::util::js::drop_point(&args.to);
        let measured = crate::handler::snippet_value(&target, &expression).await?;
        let end = args.drop_point(&measured)?;
        let blocked = drag_between(&target, start, end).await?;
        let note = None;
        dragged_reply(
            &args,
            Dragged {
                start,
                end,
                note,
                blocked,
            },
        )
    }
}

/// The mouse event `kind` of a drag at `(x, y)`, with `buttons` down.
fn mouse(kind: &str, (x, y): (f64, f64), buttons: u8) -> Value {
    json!({"type": kind, "x": x, "y": y, "button": "left", "buttons": buttons, "clickCount": 1})
}

/// Presses the left button at `start`, moves along [`drag_path`] with it
/// held and releases it at `end`: Chrome turns these into pointer events
/// and, over a `draggable` element, into HTML5 drag and drop. The last
/// move is sent twice: the element a drag enters gets a `dragenter`, and
/// the `dragover` by which it takes the drop only with the next move, so a
/// target smaller than the last step got nothing (a hand on the target
/// keeps sending them). What blocked the page meanwhile, if anything: the
/// moves after it are not sent, as Chrome would drop them, and the button goes up where
/// the page had the mouse ([`gesture::give_up_drag`]), as it does when a move fails.
async fn drag_between(
    target: &CdpTarget,
    start: (f64, f64),
    end: (f64, f64),
) -> Result<Option<DragBlocked>, CallToolError> {
    if let Some(blocked) = pressed(target, start).await? {
        return Ok(Some(blocked));
    }
    let mut at = start;
    // Every move comes after a pause, as the release.
    for point in drag_path(start, end).into_iter().chain([end]) {
        tokio::time::sleep(DRAG_STEP_PAUSE).await;
        let moving = mouse("mouseMoved", point, 1);
        let moving = crate::handler::send_unless_blocked(target, MOUSE, moving);
        // As text: the tool error type is not `Send`.
        let stopped = match moving.await.map_err(|error| error.to_string()) {
            Ok(Ok(_)) => {
                at = point;
                continue;
            }
            Ok(Err(blocked)) => blocked,
            Err(error) => {
                gesture::give_up_drag(target, at).await;
                return Err(CallToolError::from_message(error));
            }
        };
        if !matches!(stopped, Interruption::Missed(_)) {
            at = point;
        }
        gesture::give_up_drag(target, at).await;
        return Ok(Some(DragBlocked::Stopped(at, stopped)));
    }
    tokio::time::sleep(DRAG_STEP_PAUSE).await;
    let release = vec![mouse("mouseReleased", end, 0)];
    let blocked = gesture::ended(target, MOUSE, release).await?;
    Ok(blocked.map(DragBlocked::Dropped))
}

/// Presses the left button at `start`, where the mouse goes first; what blocked the page
/// by then, if anything.
async fn pressed(
    target: &CdpTarget,
    start: (f64, f64),
) -> Result<Option<DragBlocked>, CallToolError> {
    if let Some(blocked) = move_mouse(target, start).await? {
        return Ok(Some(DragBlocked::Unpressed(blocked)));
    }
    let button = (
        mouse("mousePressed", start, 1),
        mouse("mouseReleased", start, 0),
    );
    let blocked = gesture::pressed(target, MOUSE, button).await?;
    Ok(blocked.map(|blocked| match blocked {
        Interruption::Missed(_) => DragBlocked::Unpressed(blocked),
        // No drag began yet: it is owed the release alone.
        _ => DragBlocked::Stopped(start, blocked),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::cdp_domains::own_world;
    use crate::handler::cdp_domains::tests::{
        call, mock_handler, reply_text, spawn_recording_mock,
    };

    /// A Chrome page where the element to drag is at (10, 20) and the drop
    /// target answers `drop` (the drop-point snippet).
    async fn page(
        drop: Value,
    ) -> &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools {
        let mock = spawn_recording_mock().await;
        mock.respond_with("Runtime.evaluate", move |params| {
            let expression = params["expression"].as_str().unwrap_or_default();
            let value = if expression.contains("elementFromPoint") {
                json!({"status": "ok", "x": 10, "y": 20})
            } else {
                drop.clone()
            };
            json!({"result": {"result": {"type": "object", "value": value}}})
        });
        mock
    }

    /// ISSUE-30: drag presses on the checked point of 'from', moves in
    /// steps with the button held and releases on the centre of 'to'.
    #[tokio::test]
    async fn drag_presses_moves_and_releases() {
        // Given an element at (10, 20) and a drop target at (110, 220)
        let mock = page(json!({"status": "ok", "x": 110, "y": 220})).await;
        let handler = mock_handler(mock.http_port);
        // When it is dragged onto the target
        let args = json!({"from": "#card", "to": "#column"});
        let reply = DragTool::handle(call("drag", args), &handler)
            .await
            .unwrap();
        // Then the mouse is pressed there, moved in steps and released there
        let events: Vec<Value> = mock
            .commands_named("Input.dispatchMouseEvent")
            .into_iter()
            .map(|c| c.params)
            .collect();
        let kinds: Vec<&str> = events.iter().filter_map(|e| e["type"].as_str()).collect();
        // (the first move is the check's, with the mouse on 'from': #255)
        // and the last is sent twice: a drag's target takes it from the
        // move after the one that enters it on
        assert_eq!(kinds.len(), 5 + DRAG_STEPS as usize, "{kinds:?}");
        assert_eq!(events[events.len() - 3], events[events.len() - 2]);
        assert_eq!(&kinds[..3], ["mouseMoved", "mouseMoved", "mousePressed"]);
        assert_eq!(kinds.last(), Some(&"mouseReleased"));
        assert_eq!(
            (events[2]["x"].clone(), events[2]["buttons"].clone()),
            (json!(10.0), json!(1))
        );
        let last_move = &events[events.len() - 2];
        assert_eq!(
            (last_move["x"].clone(), last_move["y"].clone()),
            (json!(110.0), json!(220.0))
        );
        assert_eq!(last_move["buttons"], 1);
        assert_eq!(
            reply_text(&reply),
            "Dragged '#card' onto '#column', from (10, 20) to (110, 220)."
        );
    }

    /// ISSUE-30: a drop target out of the viewport fails before anything
    /// is pressed.
    #[tokio::test]
    async fn a_drop_target_out_of_view_presses_nothing() {
        let mock = page(json!({"status": "outside"})).await;
        let handler = mock_handler(mock.http_port);
        let args = json!({"from": "#card", "to": "#far"});
        let error = DragTool::handle(call("drag", args), &handler)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("'#far' is outside the viewport"), "{error}");
        let pressed = mock
            .commands_named("Input.dispatchMouseEvent")
            .into_iter()
            .any(|c| c.params["type"] != "mouseMoved");
        assert!(!pressed);
    }

    /// #463: a drag that something stops before its drop has the button go up where the
    /// page had the mouse, once it runs again: one made with the mouse, which nothing else
    /// ends, had it held from then on. So has one that fails. One that the page missed
    /// from the start owes it nothing.
    #[tokio::test]
    async fn a_stopped_drag_lets_the_button_go() {
        use crate::handler::cdp_domains::input::gesture::tests::{
            By, blocked_at, blocked_at_the, inputs_then,
        };
        let released = ["Input.cancelDragging", "mouseReleased"];
        for by in [By::Pause, By::Alert] {
            // Given a page that is blocked as it gets the third move of a drag
            let (mock, handler) = blocked_at_the(4, "mouseMoved", by).await;
            let session = handler.session(None).await.unwrap();
            let target = session.target(None).await.unwrap();
            // When it is dragged, Then it stops where the page had the mouse
            let dragged = drag_between(&target, (0.0, 0.0), (100.0, 50.0)).await;
            let Ok(Some(DragBlocked::Stopped(at, Interruption::Missed(_)))) = dragged else {
                panic!("{by:?}: {dragged:?}");
            };
            assert_eq!(at, (20.0, 10.0));
            // And the button goes up there once it runs again
            mock.clear_commands();
            by.end(mock);
            assert_eq!(inputs_then(mock, 2).await, released, "{by:?}");
            let up = mock.commands_named(MOUSE).pop().unwrap().params;
            assert_eq!((&up["x"], &up["y"]), (&json!(20.0), &json!(10.0)));

            // Given one that is blocked before the button goes down, Then it gets nothing
            let (mock, handler) = blocked_at("mousePressed", by).await;
            let session = handler.session(None).await.unwrap();
            let target = session.target(None).await.unwrap();
            let dragged = drag_between(&target, (0.0, 0.0), (100.0, 50.0)).await;
            let Ok(Some(DragBlocked::Unpressed(Interruption::Missed(_)))) = dragged else {
                panic!("{by:?}: {dragged:?}");
            };
            mock.clear_commands();
            by.end(mock);
            assert!(inputs_then(mock, 1).await.is_empty(), "{by:?}");
        }
        // Given a page whose browser refuses a move, Then the button goes up too
        let mock = spawn_recording_mock().await;
        mock.respond_with(MOUSE, |params| {
            match params["buttons"] == 1 && params["x"] != 0.0 {
                true => json!({"error": {"code": -32000, "message": "no"}}),
                false => json!({}),
            }
        });
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let target = session.target(None).await.unwrap();
        let dragged = drag_between(&target, (0.0, 0.0), (100.0, 50.0)).await;
        assert!(dragged.unwrap_err().to_string().contains("no"));
        let sent = inputs_then(mock, 5).await;
        assert_eq!(sent[sent.len() - 2..], released);
    }

    /// #256: 'from' in a same-origin iframe (reached with `>>>`) and 'to'
    /// in the page are refused as two documents, as the page tells them,
    /// before anything is checked, moved or pressed.
    #[tokio::test]
    async fn a_drag_across_two_documents_is_refused() {
        // Given a page answering that the two elements are in two documents
        let mock = spawn_recording_mock().await;
        mock.respond_with(
            "Runtime.evaluate",
            |_| json!({"result": {"result": {"type": "boolean", "value": true}}}),
        );
        let handler = mock_handler(mock.http_port);
        // When one is dragged onto the other
        let args = json!({"from": "#fr >>> #x", "to": "#dst"});
        let error = DragTool::handle(call("drag", args), &handler)
            .await
            .unwrap_err()
            .to_string();
        // Then it fails naming both, after the one check
        assert_eq!(
            error,
            "'#fr >>> #x' and '#dst' are in different documents (an iframe's and the page's, or two iframes'): a drag presses and releases in one document; nothing was dragged."
        );
        let checks = mock.commands_named("Runtime.evaluate");
        assert_eq!(checks.len(), 1);
        let expression = own_world::snippet_of(&checks[0].params);
        assert!(expression.contains("ownerDocument !== b.ownerDocument"));
        assert!(mock.commands_named("Input.dispatchMouseEvent").is_empty());
    }

    /// #307's family: a drag whose drop opened a dialog is done and notes
    /// it; one the page blocked before its drop (a dragstart handler's
    /// dialog) fails saying where it stopped, or that it did not begin.
    #[test]
    fn a_dialog_during_a_drag_says_how_far_it_got() {
        let args: DragTool = serde_json::from_value(json!({"from": "#a", "to": "#b"})).unwrap();
        let alert = || {
            let alert = json!({"type": "alert", "message": "drop"});
            Interruption::Dialog(crate::handler::dialogs::OpenDialog::from_chrome(&alert))
        };
        let dragged = |blocked| Dragged {
            start: (1.0, 2.0),
            end: (9.0, 8.0),
            note: None,
            blocked: Some(blocked),
        };
        let reply = dragged_reply(&args, dragged(DragBlocked::Dropped(alert()))).unwrap();
        assert!(
            reply_text(&reply).starts_with("Dragged '#a' onto '#b', from (1, 2) to (9, 8). The page opened a JavaScript alert dialog (\"drop\")"),
            "{}",
            reply_text(&reply)
        );
        for (blocked, says) in [
            (
                DragBlocked::Stopped((5.0, 5.0), alert()),
                "The drag of '#a' stopped at (5, 5), before its drop on '#b': the page blocked, and the button goes up there once it runs again. The page opened",
            ),
            (
                DragBlocked::Unpressed(alert()),
                "Nothing was dragged: the page blocked before the button went down. The page opened",
            ),
        ] {
            let error = dragged_reply(&args, dragged(blocked))
                .unwrap_err()
                .to_string();
            assert!(error.starts_with(says), "{error}");
        }
    }

    /// ISSUE-30: the path ends on the target, in whole pixels.
    #[test]
    fn the_path_ends_on_the_target() {
        let path = drag_path((0.0, 0.0), (15.0, 5.0));
        assert_eq!(path.len(), DRAG_STEPS as usize);
        assert_eq!(path[0], (2.0, 1.0));
        assert_eq!(path.last(), Some(&(15.0, 5.0)));
    }

    /// #407: Firefox starts a drag some pixels from the press: the moves
    /// that take the mouse that far come before the look for the page's own
    /// drag, however short the path is, and at least its last point after.
    #[test]
    fn a_drag_is_looked_for_once_the_mouse_is_far_enough() {
        let split = |down: f64| {
            let path = drag_path((100.0, 15.0), (100.0, 15.0 + down));
            let (first, rest) = past_threshold(&path, (100.0, 15.0));
            assert!(first.len() + rest.len() >= path.len(), "{down}");
            assert_eq!(rest.last(), path.last(), "{down}");
            (first.len(), first.last().map(|at| at.1 - 15.0), rest.len())
        };
        // Given a target as far as a long list's, one move is enough
        assert_eq!(split(300.0), (1, Some(30.0), 9));
        // When it is the next row, 30 px below, Then four are sent before
        assert_eq!(split(30.0), (4, Some(12.0), 6));
        // And a path shorter than that is sent whole, its end twice
        assert_eq!(split(8.0), (10, Some(8.0), 1));
    }
}
