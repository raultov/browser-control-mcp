use crate::handler::McpHandler;
use crate::handler::chrome_instance::launch::ChromeFeature;
use rust_mcp_sdk::{
    macros,
    schema::{CallToolError, CallToolRequestParams, CallToolResult},
};

#[macros::mcp_tool(
    name = "restart_browser",
    description = "Restarts an instance's browser (closing its tabs), optionally with another proxy or presets. A browser the server attached to (not launched) is not restarted: the call fails saying so."
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct RestartChromeTool {
    /// Default: 'default'.
    pub instance_id: Option<String>,
    /// Proxy URL; credentials go to enable_proxy_auth. Default: the current one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proxy_server: Option<String>,

    /// Presets: WEBGL_SOFTWARE. Default: the current ones; [] clears them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub features: Option<Vec<ChromeFeature>>,

    /// Import the user's Chrome cookies (needs --allow-cookie-import; Chrome only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_cookies: Option<bool>,

    /// Chrome profile to import from (e.g. 'Profile 1'). Default: the last used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_profile: Option<String>,
}

impl RestartChromeTool {
    /// The arguments with `proxy_server` as the browsers take it
    /// (`host:port` gets `http://`); one of another shape fails before the
    /// browser stops (#110).
    pub(crate) fn with_checked_proxy(mut self) -> Result<Self, CallToolError> {
        self.proxy_server = super::open_instance::checked_proxy("proxy_server", self.proxy_server)?;
        Ok(self)
    }

    pub async fn handle(
        params: CallToolRequestParams,
        handler: &McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let tool: RestartChromeTool = serde_json::from_value(serde_json::Value::Object(
            params.arguments.unwrap_or_default(),
        ))
        .map_err(|e| CallToolError::from_message(format!("Failed to parse arguments: {}", e)))?;
        let tool = tool.with_checked_proxy()?;

        let session = handler.session(tool.instance_id.clone()).await?;

        let seed_report = super::cookie_seed::prepare_seed_report(
            tool.copy_cookies == Some(true),
            tool.source_profile.as_deref(),
            handler.flags.allow_cookie_import,
            handler.base_params.browser.user_profile,
        )
        .map_err(CallToolError::from_message)?;

        session.check_not_attached().await?;
        // Before taking the manager: a first connection holds the client
        // slot while it waits for the manager (one lock order everywhere).
        session.reset_connection_state().await;
        let mut manager = session.chrome_manager.lock().await;

        if let Err(e) = manager.stop_instance().await {
            return Err(CallToolError::from_message(format!(
                "Failed to stop Chrome: {}",
                e
            )));
        }

        // Omitted: keep the instance's own proxy (open_instance's `proxy`),
        // as Firefox does.
        let proxy = tool
            .proxy_server
            .or_else(|| manager.proxy().map(str::to_string))
            .or_else(|| handler.proxy.proxy_server.clone());
        manager.set_proxy(proxy);
        manager.set_seed_profile(seed_report);

        let features = tool.features.unwrap_or_else(|| manager.features().to_vec());
        let summary = describe_features(&features);
        manager.set_features(features.clone());

        if let Err(e) = manager.ensure_instance().await {
            return Err(CallToolError::from_message(format!(
                "Failed to start Chrome: {}",
                e
            )));
        }
        // Nothing ran yet, and a Chrome already on the port was attached.
        if manager.is_attached().await {
            return Err(CallToolError::from_message(
                super::attached_restart_refused(manager.get_port()),
            ));
        }

        drop(manager);
        record_features(handler, tool.instance_id.as_deref(), &features);
        first_tab_registered(&session).await;
        Ok(CallToolResult::text_content(vec![
            format!("Chrome instance restarted successfully. Features: {summary}.").into(),
        ]))
    }
}

/// How long `restart_browser` waits for the new browser's first page to be
/// registered.
const FIRST_TAB_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Registers the new browser's first page as a tab, as on Firefox: the
/// session connection starts target discovery; waits (at most
/// [`FIRST_TAB_WAIT`]) for it. Best effort: the restart itself succeeded,
/// and the next tool connects anyway.
async fn first_tab_registered(session: &crate::handler::BrowserSession) {
    if session.get_or_connect().await.is_err() {
        return;
    }
    let tabs = &session.tabs;
    let deadline = tokio::time::Instant::now() + FIRST_TAB_WAIT;
    while crate::util::sync::read(tabs).tabs.is_empty() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    super::tab_lifecycle::registrations_done(tabs, FIRST_TAB_WAIT).await;
}

/// Updates the features of the instance's registry descriptor, if any.
fn record_features(handler: &McpHandler, instance_id: Option<&str>, features: &[ChromeFeature]) {
    let instance_id = instance_id.unwrap_or("default");
    let descriptors = handler.registry.list_descriptors();
    if let Some(desc) = descriptors.iter().find(|d| d.id == instance_id) {
        let mut updated = desc.clone();
        updated.features = features.iter().map(|f| f.as_name().to_string()).collect();
        handler.registry.register_descriptor(updated);
    }
}

/// Renders the requested presets for the tool response so the caller can confirm
/// what the restarted browser actually has enabled.
fn describe_features(features: &[ChromeFeature]) -> String {
    if features.is_empty() {
        return "none".to_string();
    }
    features
        .iter()
        .map(|f| f.as_name().to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::chrome_instance::ChromeManager;
    use crate::handler::chrome_instance::MockChromeManager;
    use crate::handler::chrome_instance::open_instance::OpenInstanceTool;
    use rust_mcp_sdk::schema::CallToolRequestParams;
    use serde_json::json;
    use std::sync::Arc;
    use tokio::sync::Mutex;

    #[tokio::test]
    async fn test_restart_chrome_params_deserialization() {
        let params: Result<CallToolRequestParams, _> = serde_json::from_value(json!({
            "name": "restart_browser",
            "arguments": {}
        }));
        assert!(params.is_ok());
    }

    #[tokio::test]
    async fn test_restart_chrome_tool_deserialization() {
        let tool: Result<RestartChromeTool, _> = serde_json::from_value(json!({}));
        assert!(tool.is_ok());
        assert!(tool.unwrap().features.is_none());
    }

    /// AUD-LC-06: restarting a Chrome the server did not launch (attached
    /// on its port) fails, saying why, instead of reporting a restart that
    /// kept the same process and ignored the presets.
    #[tokio::test]
    async fn attached_chrome_is_not_restarted() {
        // Given the default instance attached to a Chrome already running
        let mut handler = McpHandler::new_test();
        let mut manager = MockChromeManager::new(9222);
        manager.set_running(true);
        manager.set_attached(true);
        Arc::get_mut(&mut handler.default_session)
            .unwrap()
            .chrome_manager = Arc::new(Mutex::new(manager));
        // When restart_browser asks for a preset
        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "restart_browser",
            "arguments": {"features": ["WEBGL_SOFTWARE"]}
        }))
        .unwrap();
        let error = RestartChromeTool::handle(params, &handler)
            .await
            .unwrap_err()
            .to_string();
        // Then it fails naming the port, and nothing was stopped or changed
        assert!(error.contains("did not launch"), "{error}");
        assert!(error.contains("port 9222"), "{error}");
        let manager = handler.default_session.chrome_manager.lock().await;
        let mock = manager
            .as_any()
            .downcast_ref::<MockChromeManager>()
            .unwrap();
        assert!(mock.is_running_mock());
        assert!(mock.features().is_empty());
    }

    #[tokio::test]
    async fn test_restart_chrome_handle() {
        let mut handler = McpHandler::new_test();
        Arc::get_mut(&mut handler.default_session)
            .unwrap()
            .chrome_manager = Arc::new(Mutex::new(MockChromeManager::new(9999)));

        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "restart_browser",
            "arguments": { "instance_id": "default" }
        }))
        .unwrap();

        let result = RestartChromeTool::handle(params, &handler).await;
        assert!(result.is_ok(), "Handle should succeed: {:?}", result.err());

        let call_result = result.unwrap();
        assert!(!call_result.content.is_empty());
        let content_str = format!("{:?}", call_result.content);
        assert!(
            content_str.contains("Chrome instance restarted successfully"),
            "Content didn't match: {}",
            content_str
        );
    }

    #[tokio::test]
    async fn given_known_feature_when_handling_then_manager_receives_it() {
        let mut handler = McpHandler::new_test();
        Arc::get_mut(&mut handler.default_session)
            .unwrap()
            .chrome_manager = Arc::new(Mutex::new(MockChromeManager::new(9999)));

        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "restart_browser",
            "arguments": { "instance_id": "default", "features": ["WEBGL_SOFTWARE"] }
        }))
        .unwrap();

        RestartChromeTool::handle(params, &handler)
            .await
            .expect("handle must succeed");

        let manager = handler.default_session.chrome_manager.lock().await;
        let mock = manager
            .as_any()
            .downcast_ref::<MockChromeManager>()
            .expect("manager must be the MockChromeManager");
        assert_eq!(mock.features(), &[ChromeFeature::WebglSoftware]);
    }

    /// AUD-LC-02: a restart without `proxy_server` keeps the instance's own
    /// proxy (it was replaced by the global one, or none, silently).
    #[tokio::test]
    async fn restart_without_proxy_keeps_the_instance_proxy() {
        // Given an instance launched with its own proxy
        let mut handler = McpHandler::new_test();
        let mut manager = MockChromeManager::new(9999);
        manager.set_proxy(Some("http://own-proxy:3128".into()));
        Arc::get_mut(&mut handler.default_session)
            .unwrap()
            .chrome_manager = Arc::new(Mutex::new(manager));
        // When restart_browser runs without proxy_server
        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "restart_browser",
            "arguments": { "instance_id": "default" }
        }))
        .unwrap();
        RestartChromeTool::handle(params, &handler).await.unwrap();
        // Then the relaunch keeps that proxy
        let manager = handler.default_session.chrome_manager.lock().await;
        assert_eq!(manager.proxy(), Some("http://own-proxy:3128"));
    }

    /// #380: a restart without `features` keeps the instance's presets and
    /// `[]` clears them, as the schema says ("Default: none" was not what
    /// happened).
    #[tokio::test]
    async fn restart_without_features_keeps_the_instance_presets() {
        // Given an instance launched with the software WebGL preset
        let mut handler = McpHandler::new_test();
        let mut manager = MockChromeManager::new(9999);
        manager.set_features(vec![ChromeFeature::WebglSoftware]);
        Arc::get_mut(&mut handler.default_session)
            .unwrap()
            .chrome_manager = Arc::new(Mutex::new(manager));
        let restart = async |arguments: serde_json::Value| {
            let params = json!({"name": "restart_browser", "arguments": arguments});
            let params = serde_json::from_value(params).unwrap();
            let reply = RestartChromeTool::handle(params, &handler).await.unwrap();
            format!("{:?}", reply.content)
        };
        // When it is restarted without features, Then it keeps them
        let kept = restart(json!({})).await;
        assert!(kept.contains("Features: WEBGL_SOFTWARE"), "{kept}");
        // And an empty list clears them
        let cleared = restart(json!({"features": []})).await;
        assert!(cleared.contains("Features: none"), "{cleared}");
        // And the argument's description says both
        let schema = serde_json::to_value(RestartChromeTool::tool().input_schema).unwrap();
        let said = schema["properties"]["features"]["description"].as_str();
        let said = said.unwrap_or_default();
        assert!(
            said.contains("Default: the current ones") && said.contains("[]"),
            "{said}"
        );
    }

    #[tokio::test]
    async fn given_unknown_feature_when_handling_then_it_is_rejected() {
        let handler = McpHandler::new_test();

        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "restart_browser",
            "arguments": { "features": ["DISABLE_WEB_SECURITY"] }
        }))
        .unwrap();

        let result = RestartChromeTool::handle(params, &handler).await;
        assert!(
            result.is_err(),
            "arbitrary presets must not reach the launcher"
        );
    }

    #[tokio::test]
    async fn given_no_features_when_handling_then_response_reports_none() {
        let mut handler = McpHandler::new_test();
        Arc::get_mut(&mut handler.default_session)
            .unwrap()
            .chrome_manager = Arc::new(Mutex::new(MockChromeManager::new(9999)));

        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "restart_browser",
            "arguments": { "instance_id": "default" }
        }))
        .unwrap();

        let call_result = RestartChromeTool::handle(params, &handler)
            .await
            .expect("handle must succeed");
        let content_str = format!("{:?}", call_result.content);
        assert!(content_str.contains("Features: none"), "{content_str}");
    }

    #[test]
    fn given_tool_schema_when_listed_then_it_constrains_features_to_the_allowed_presets() {
        let schema = serde_json::to_value(RestartChromeTool::tool().input_schema).unwrap();

        // The description alone mentions the preset names, so assert on the
        // machine-readable constraint instead. The derive emits one single-value
        // `enum` per variant, so compare the flattened union.
        let mut enumerations = Vec::new();
        collect_enums(&schema, &mut enumerations);
        let mut allowed: Vec<String> = enumerations.into_iter().flatten().collect();
        allowed.sort();
        allowed.dedup();

        assert_eq!(
            allowed,
            vec!["WEBGL_SOFTWARE".to_string()],
            "features must be schema-constrained to the closed preset list; schema was {schema:#}"
        );

        // Omitting the field must stay legal, otherwise a plain restart is
        // schema-invalid for strict clients.
        let required = schema
            .get("required")
            .and_then(|r| r.as_array())
            .map(|r| r.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>())
            .unwrap_or_default();
        assert!(
            !required.contains(&"features"),
            "features must be optional; schema was {schema:#}"
        );
    }

    /// Walks the schema collecting every `enum` array of strings, wherever the
    /// derive decided to place it (inline, under `items`, or in `$defs`).
    fn collect_enums(value: &serde_json::Value, out: &mut Vec<Vec<String>>) {
        match value {
            serde_json::Value::Object(map) => {
                if let Some(serde_json::Value::Array(values)) = map.get("enum") {
                    out.push(
                        values
                            .iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect(),
                    );
                }
                for nested in map.values() {
                    collect_enums(nested, out);
                }
            }
            serde_json::Value::Array(items) => {
                for nested in items {
                    collect_enums(nested, out);
                }
            }
            _ => {}
        }
    }

    /// Every preset a client may pass in `features`.
    ///
    /// The explicit length makes adding a `ChromeFeature` variant a compile
    /// error here, so a new preset cannot slip past the coverage test below.
    const ALL_FEATURE_PRESETS: [ChromeFeature; 1] = [ChromeFeature::WebglSoftware];

    #[test]
    fn given_every_feature_preset_when_building_tool_descriptions_then_literal_is_documented() {
        // Documented where the agent fills it in: the `features` argument.
        let features = |tool: rust_mcp_sdk::schema::Tool| {
            let schema = serde_json::to_value(tool.input_schema).unwrap();
            schema["properties"]["features"]["description"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        };
        let open_instance_description = features(OpenInstanceTool::tool());
        let restart_chrome_description = features(RestartChromeTool::tool());

        for feature in ALL_FEATURE_PRESETS {
            // Matched exhaustively on purpose: a new variant fails to compile
            // until it is also listed in ALL_FEATURE_PRESETS.
            let literal = match feature {
                ChromeFeature::WebglSoftware => feature.as_name(),
            };
            assert!(
                open_instance_description.contains(literal),
                "open_instance's features argument must name the '{literal}' preset; got: {open_instance_description}"
            );
            assert!(
                restart_chrome_description.contains(literal),
                "restart_browser's features argument must name the '{literal}' preset; got: {restart_chrome_description}"
            );
        }
    }

    #[test]
    fn given_features_when_describing_then_names_are_joined() {
        assert_eq!(describe_features(&[]), "none");
        assert_eq!(
            describe_features(&[ChromeFeature::WebglSoftware]),
            "WEBGL_SOFTWARE"
        );
    }
}
