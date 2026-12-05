use flycut_core::api::{
    bearer_token_matches, is_read_only, method_allowed, Request, Response, API_VERSION,
};
use serde_json::json;

#[test]
fn versioned_protocol_round_trips_and_preserves_correlation_id() {
    let request = Request::parse(
        r#"{"version":1,"method":"history.list","params":{"limit":8},"id":"round-trip"}"#,
    )
    .expect("valid version 1 request parses");
    assert_eq!(request.version, API_VERSION);
    assert_eq!(request.method, "history.list");
    let response = Response::success(&request, json!({"entries": []}));
    let encoded = serde_json::to_string(&response).expect("response serializes");
    let decoded: Response = serde_json::from_str(&encoded).expect("response parses again");
    assert_eq!(decoded, response);
    assert_eq!(decoded.id, Some(json!("round-trip")));
}

#[test]
fn unsupported_versions_and_malformed_requests_are_rejected() {
    assert!(Request::parse(r#"{"version":2,"method":"history.list"}"#).is_err());
    assert!(Request::parse(r#"{"version":1}"#).is_err());
}

#[test]
fn bearer_auth_rejects_missing_or_wrong_credentials() {
    assert!(bearer_token_matches(Some("secret"), Some("Bearer secret")));
    assert!(!bearer_token_matches(Some("secret"), None));
    assert!(!bearer_token_matches(Some("secret"), Some("Bearer wrong")));
    assert!(bearer_token_matches(None, None));
}

#[test]
fn read_only_policy_allows_queries_but_denies_mutations() {
    assert!(is_read_only("history.list"));
    assert!(is_read_only("clipboard.get"));
    assert!(!is_read_only("clipboard.set"));
    assert!(!is_read_only("history.delete"));
    assert!(!is_read_only("paste.entry"));
    assert!(method_allowed("history.list", false));
    assert!(!method_allowed("clipboard.set", false));
    assert!(method_allowed("clipboard.set", true));
}

#[test]
fn network_and_mcp_features_default_off() {
    let config = flycut_core::config::Config::default();
    assert!(!config.api.http.enabled);
    assert_eq!(config.api.http.bind, "127.0.0.1");
    assert!(!config.mcp.enabled);
    assert!(!config.mcp.allow_write);
    assert!(config.mcp.redact_secrets);
    for path in [
        "api.http.enabled",
        "api.http.bind",
        "api.http.port",
        "api.http.bearer_token_file",
        "api.http.cors",
        "mcp.enabled",
        "mcp.allow_write",
        "mcp.max_entries",
        "mcp.redact_secrets",
    ] {
        assert!(
            flycut_core::config::KEYS.iter().any(|key| key.path == path),
            "missing typed key: {path}"
        );
    }
}
