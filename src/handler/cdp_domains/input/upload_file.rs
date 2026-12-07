use crate::handler::McpHandler;
use crate::handler::cdp_domains::cdp_target::CdpTarget;
use rust_mcp_sdk::{
    macros,
    schema::{CallToolError, CallToolRequestParams, CallToolResult},
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[macros::mcp_tool(
    name = "upload_file",
    description = "Sets the files of an <input type=file>, or of the one a <label> is for, as if picked in the file chooser (the page gets input and change). Paths: absolute files under the upload roots (the working and temp directories and --upload-root ones)."
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct UploadFileTool {
    /// Default: 'default'.
    pub instance_id: Option<String>,
    /// Default: the active tab.
    pub tab_id: Option<String>,
    /// A snapshot ref (e12) or a CSS selector.
    pub selector: String,
    /// 1 to 20 absolute paths of existing files (several need a 'multiple' input).
    pub paths: Vec<String>,
}

/// Most files one call sets.
const MAX_FILES: usize = 20;

impl UploadFileTool {
    /// The paths to hand the browser, once each was checked: absolute, an
    /// existing file, under one of `roots` (default: the working and temp
    /// directories) once resolved, so `..` and symlinks cannot leave them.
    /// The browser gets the resolved paths (#136): it opens a file only
    /// when the page reads it, and a symlink repointed in the meantime
    /// would lead it out of the roots.
    pub(crate) fn checked_paths(&self, roots: &[PathBuf]) -> Result<Vec<String>, CallToolError> {
        let fail = |message: String| Err(CallToolError::from_message(message));
        if !(1..=MAX_FILES).contains(&self.paths.len()) {
            return fail(format!(
                "upload_file takes 1 to {MAX_FILES} paths, got {}",
                self.paths.len()
            ));
        }
        let roots = allowed_roots(roots);
        let mut checked = Vec::with_capacity(self.paths.len());
        for path in &self.paths {
            if !Path::new(path).is_absolute() {
                return fail(format!("'{path}' is not an absolute path"));
            }
            let Ok(resolved) = std::fs::canonicalize(path) else {
                return fail(format!("'{path}' does not exist"));
            };
            if !resolved.is_file() {
                return fail(format!("'{path}' is not a file"));
            }
            if !roots.iter().any(|root| resolved.starts_with(root)) {
                let shown: Vec<String> = roots.iter().map(|r| r.display().to_string()).collect();
                return fail(format!(
                    "'{path}' is outside the upload roots ({}); start the server with --upload-root <dir> to allow another directory",
                    shown.join(", ")
                ));
            }
            checked.push(browser_path(&resolved));
        }
        Ok(checked)
    }

    /// Whether the input can take the files (shared by every browser):
    /// `outcome` is [`crate::util::js::file_input`]'s.
    pub(crate) fn check_input(&self, outcome: &Value) -> Result<(), CallToolError> {
        let selector = &self.selector;
        let fail = |message: String| Err(CallToolError::from_message(message));
        let named = match outcome["via_label"] == true {
            true => format!("'{selector}' is a <label> whose file input"),
            false => format!("'{selector}'"),
        };
        match outcome["status"].as_str() {
            Some("ok") if self.paths.len() > 1 && outcome["multiple"] != true => fail(format!(
                "{named} takes one file (no 'multiple' attribute); {} were given",
                self.paths.len()
            )),
            Some("ok") => Ok(()),
            Some("not_file") => fail(format!("'{selector}' is not an <input type=file>")),
            Some("disabled") => fail(format!("{named} is disabled")),
            _ => fail(format!(
                "Element not found for selector: {selector}{}",
                crate::util::js::ref_hint(selector)
            )),
        }
    }

    /// The reply from the names the input holds (shared by every browser),
    /// naming the input when a `<label>` led to it (`input`,
    /// [`crate::util::js::file_input`]'s outcome).
    pub(crate) fn reply(&self, names: &Value, input: &Value) -> CallToolResult {
        let names: Vec<&str> = names
            .as_array()
            .map(|n| n.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let body = serde_json::to_string_pretty(&json!({ "files": names })).unwrap_or_default();
        let on = match input["via_label"] == true {
            true => format!(
                "the file input of the <label> '{}' ({})",
                self.selector,
                input["input"].as_str().unwrap_or("input")
            ),
            false => format!("'{}'", self.selector),
        };
        let first = format!("Set {} file(s) on {on}: {}.", names.len(), names.join(", "));
        CallToolResult::text_content(vec![format!("{first}\n{body}").into()])
    }

    pub async fn handle(
        params: CallToolRequestParams,
        handler: &McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let args: UploadFileTool = crate::handler::parse_args(params)?;
        let files = args.checked_paths(&handler.upload_roots)?;
        let target = crate::handler::resolve_target_at(
            handler,
            args.instance_id.clone(),
            args.tab_id.clone(),
            Some(&args.selector),
        )
        .await?;
        let selector = &args.selector;
        let input = crate::util::js::file_input(selector);
        let input = crate::handler::snippet_value(&target, &input).await?;
        args.check_input(&input)?;
        set_files(&target, selector, files).await?;
        let names = crate::util::js::file_names(selector);
        let names = crate::handler::snippet_value(&target, &names).await?;
        Ok(args.reply(&names, &input))
    }
}

/// The roots files may come from, resolved (those that do not exist left out).
pub(crate) fn allowed_roots(roots: &[PathBuf]) -> Vec<PathBuf> {
    let defaults;
    let roots = if roots.is_empty() {
        defaults = [
            std::env::current_dir().unwrap_or_default(),
            std::env::temp_dir(),
        ];
        &defaults[..]
    } else {
        roots
    };
    roots
        .iter()
        .filter_map(|root| std::fs::canonicalize(root).ok())
        .collect()
}

/// A resolved path as the browser takes it: on Windows, `canonicalize`
/// writes `\\?\C:\…` (or `\\?\UNC\server\…`), a form that is not a
/// usual file path; it is given as `C:\…` (or `\\server\…`).
fn browser_path(resolved: &Path) -> String {
    let text = resolved.to_string_lossy();
    if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{unc}");
    }
    text.strip_prefix(r"\\?\").unwrap_or(&text).to_string()
}

/// `DOM.setFileInputFiles` on the element `selector` names, or on the file
/// input of the `<label>` it names (by its remote object, released
/// afterwards).
async fn set_files(
    target: &CdpTarget,
    selector: &str,
    files: Vec<String>,
) -> Result<(), CallToolError> {
    let params = json!({"expression": crate::util::js::file_input_element(selector)});
    let found = crate::handler::send_or(target, "Runtime.evaluate", params, "CDP Error").await?;
    let object = found
        .result
        .as_ref()
        .and_then(|r| r.pointer("/result/objectId"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| CallToolError::from_message("The file input disappeared."))?;
    let set = json!({"files": files, "objectId": object});
    // Kept as text across the release: a tool error is not `Send`.
    let outcome = target
        .send_raw_command("DOM.setFileInputFiles", set)
        .await
        .map(|_| ())
        .map_err(|e| crate::handler::cdp_failure("CDP Error", &e));
    let release = json!({"objectId": object});
    let _ = target
        .send_raw_command("Runtime.releaseObject", release)
        .await;
    outcome.map_err(CallToolError::from_message)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An existing file inside the repository (the working directory of
    /// `cargo test`).
    fn manifest() -> String {
        format!("{}/Cargo.toml", env!("CARGO_MANIFEST_DIR"))
    }

    /// `path` as the browser gets it: resolved (#136; on Windows, with `\`).
    fn resolved(path: &str) -> String {
        browser_path(&std::fs::canonicalize(path).unwrap())
    }

    fn tool(paths: &[&str]) -> UploadFileTool {
        serde_json::from_value(json!({"selector": "#up", "paths": paths})).unwrap()
    }

    /// ISSUE-6: paths are checked before anything reaches the browser:
    /// absolute, existing files, under the upload roots (`..` resolved).
    #[test]
    fn paths_are_checked_against_the_roots() {
        let file = manifest();
        assert_eq!(
            tool(&[&file]).checked_paths(&[]).unwrap(),
            vec![resolved(&file)]
        );
        let error = |paths: &[&str], roots: &[PathBuf]| {
            tool(paths).checked_paths(roots).unwrap_err().to_string()
        };
        assert!(error(&["Cargo.toml"], &[]).contains("not an absolute path"));
        let missing = format!("{}/no-such-file", env!("CARGO_MANIFEST_DIR"));
        assert!(error(&[&missing], &[]).contains("does not exist"));
        assert!(error(&[env!("CARGO_MANIFEST_DIR")], &[]).contains("is not a file"));
        let src = PathBuf::from(format!("{}/src", env!("CARGO_MANIFEST_DIR")));
        let escaping = format!("{}/src/../Cargo.toml", env!("CARGO_MANIFEST_DIR"));
        assert!(error(&[&escaping], &[src]).contains("is outside the upload roots"));
        assert!(error(&[], &[]).contains("1 to 20 paths, got 0"));
    }

    /// #136: the browser gets the path that was checked, resolved: it opens
    /// the file only when the page reads it, and a symlink repointed in the
    /// meantime could make it read a file outside the upload roots.
    #[test]
    fn the_browser_gets_the_resolved_path() {
        // Given a file under an upload root, named through `..`
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("sub")).unwrap();
        std::fs::write(root.path().join("ok.txt"), "inside").unwrap();
        let named = root.path().join("sub").join("..").join("ok.txt");
        let named = named.to_string_lossy().to_string();
        // When it is checked
        let roots = [root.path().to_path_buf()];
        let checked = tool(&[&named]).checked_paths(&roots).unwrap();
        // Then the path handed over is the resolved one
        let resolved = std::fs::canonicalize(root.path().join("ok.txt")).unwrap();
        assert_eq!(checked, vec![browser_path(&resolved)]);
        assert!(!checked[0].contains(".."), "{checked:?}");
        // And it carries no Windows verbatim prefix the browser may refuse
        assert_eq!(browser_path(Path::new(r"\\?\C:\up\a.txt")), r"C:\up\a.txt");
        let unc = browser_path(Path::new(r"\\?\UNC\server\share\a.txt"));
        assert_eq!(unc, r"\\server\share\a.txt");
        assert_eq!(browser_path(Path::new("/up/a.txt")), "/up/a.txt");
    }

    /// ISSUE-6: the input must be an enabled file input, 'multiple' for
    /// several files.
    #[test]
    fn input_must_take_the_files() {
        let one = tool(&["/a"]);
        let two = tool(&["/a", "/b"]);
        assert!(
            one.check_input(&json!({"status": "ok", "multiple": false}))
                .is_ok()
        );
        let error = |t: &UploadFileTool, v: Value| t.check_input(&v).unwrap_err().to_string();
        assert!(error(&two, json!({"status": "ok", "multiple": false})).contains("takes one file"));
        assert!(error(&one, json!({"status": "not_file"})).contains("is not an <input type=file>"));
        assert!(error(&one, json!({"status": "missing"})).starts_with("Element not found"));
    }

    /// #285: a `<label>` leads to the file input it is for: the checks
    /// apply to that input and name the label, and the reply names the
    /// input; every snippet reaches the input the same way.
    #[test]
    fn a_label_leads_to_its_file_input() {
        // Given a label whose control is the file input #u1
        let label = |paths: &[&str]| -> UploadFileTool {
            serde_json::from_value(json!({"selector": "#l1", "paths": paths})).unwrap()
        };
        let via = |status: &str| json!({"status": status, "multiple": false, "via_label": true, "input": "input#u1"});
        let error = |t: UploadFileTool, v: Value| t.check_input(&v).unwrap_err().to_string();
        // When its input is disabled, or takes one file and gets two
        let disabled = error(label(&["/a"]), via("disabled"));
        let two = error(label(&["/a", "/b"]), via("ok"));
        // Then the errors name the label and its input
        assert_eq!(disabled, "'#l1' is a <label> whose file input is disabled");
        assert!(
            two.starts_with("'#l1' is a <label> whose file input takes one file"),
            "{two}"
        );
        // And the reply names the input the files went to
        let reply = label(&["/a"]).reply(&json!(["a.txt"]), &via("ok"));
        let text = crate::handler::cdp_domains::tests::reply_text(&reply);
        assert!(
            text.starts_with(
                "Set 1 file(s) on the file input of the <label> '#l1' (input#u1): a.txt."
            ),
            "{text}"
        );
        // And the check, the element and the names all go through the label
        for snippet in [
            crate::util::js::file_input("#l1"),
            crate::util::js::file_input_element("#l1"),
            crate::util::js::file_names("#l1"),
        ] {
            assert!(snippet.contains("fileInput(el)") && snippet.contains("el.control"));
        }
    }

    /// ISSUE-6 (Chrome): the element's remote object gets the files through
    /// DOM.setFileInputFiles; the reply names what the input holds.
    #[tokio::test]
    async fn chrome_sets_the_files_on_the_element() {
        let mock = crate::handler::cdp_domains::tests::spawn_recording_mock().await;
        mock.respond_with("Runtime.evaluate", |params| {
            let expression = params["expression"].as_str().unwrap_or_default();
            if expression.contains("'not_file'") {
                json!({"result": {"result": {"type": "object", "value": {"status": "ok", "multiple": false}}}})
            } else if !expression.contains("f.name") {
                json!({"result": {"result": {"type": "object", "objectId": "o1"}}})
            } else {
                json!({"result": {"result": {"type": "object", "value": ["Cargo.toml"]}}})
            }
        });
        let handler = crate::handler::cdp_domains::tests::mock_handler(mock.http_port);
        let args = json!({"selector": "#up", "paths": [manifest()]});
        let params = crate::handler::cdp_domains::tests::call("upload_file", args);
        let reply = UploadFileTool::handle(params, &handler).await.unwrap();
        let text = crate::handler::cdp_domains::tests::reply_text(&reply);
        assert!(
            text.starts_with("Set 1 file(s) on '#up': Cargo.toml."),
            "{text}"
        );
        let set = &mock.commands_named("DOM.setFileInputFiles")[0].params;
        let files = [resolved(&manifest())];
        assert_eq!(set, &json!({"files": files, "objectId": "o1"}));
        assert_eq!(mock.commands_named("Runtime.releaseObject").len(), 1);
    }
}
