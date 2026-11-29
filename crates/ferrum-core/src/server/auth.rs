use crate::json::JsonValue;
use http::{header::HeaderName, HeaderMap};
use std::fmt;
use std::sync::Arc;
use subtle::ConstantTimeEq;

#[derive(Clone)]
pub struct ApiKeyAuth {
    header: HeaderName,
    secret: Arc<[u8]>,
    identity: JsonValue,
    public_paths: Vec<String>,
}

impl ApiKeyAuth {
    pub fn new(
        header: &str,
        secret: impl AsRef<[u8]>,
        identity: JsonValue,
        public_paths: Vec<String>,
    ) -> Result<Self, String> {
        let header = HeaderName::from_bytes(header.as_bytes())
            .map_err(|error| format!("invalid API-key header name: {error}"))?;
        let secret = secret.as_ref();
        if secret.is_empty() {
            return Err("API key cannot be empty".to_string());
        }
        let id = identity
            .get("id")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| "API-key identity must have a UUID id".to_string())?;
        uuid::Uuid::parse_str(id).map_err(|error| format!("invalid identity UUID: {error}"))?;
        if public_paths.iter().any(|path| path.is_empty()) {
            return Err("public paths cannot contain an empty path".to_string());
        }

        Ok(Self {
            header,
            secret: Arc::from(secret),
            identity,
            public_paths,
        })
    }

    pub fn authenticates(&self, headers: &HeaderMap, path: &str) -> ApiKeyDecision {
        if self
            .public_paths
            .iter()
            .any(|pattern| path_matches(pattern, path))
        {
            return ApiKeyDecision::NotRequired;
        }

        let Some(candidate) = headers.get(&self.header) else {
            return ApiKeyDecision::Rejected;
        };
        let candidate = candidate.as_bytes();
        let valid = self.secret.as_ref().ct_eq(candidate);
        if bool::from(valid) {
            ApiKeyDecision::Authenticated(self.identity.clone())
        } else {
            ApiKeyDecision::Rejected
        }
    }
}

impl fmt::Debug for ApiKeyAuth {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ApiKeyAuth")
            .field("header", &self.header)
            .field("secret", &"[REDACTED]")
            .field("identity", &self.identity)
            .field("public_paths", &self.public_paths)
            .finish()
    }
}

pub enum ApiKeyDecision {
    NotRequired,
    Rejected,
    Authenticated(JsonValue),
}

fn path_matches(pattern: &str, path: &str) -> bool {
    if pattern == path {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix("/*") {
        let prefix = prefix.trim_end_matches('/');
        return path == prefix || path.starts_with(&format!("{prefix}/"));
    }

    let pattern_segments = pattern.split('/');
    let path_segments = path.split('/');
    let mut pattern_segments = pattern_segments.peekable();
    let mut path_segments = path_segments.peekable();
    loop {
        match (pattern_segments.next(), path_segments.next()) {
            (Some(pattern), Some(_path)) if pattern.starts_with('{') && pattern.ends_with('}') => {}
            (Some(pattern), Some(path)) if pattern == path => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;

    #[test]
    fn api_key_requires_uuid_identity() {
        for identity in [
            serde_json::json!({}),
            serde_json::json!({"id": "not-a-uuid"}),
            serde_json::json!({"id": 123}),
        ] {
            assert!(ApiKeyAuth::new("X-API-Key", "expected", identity, Vec::new()).is_err());
        }
    }

    #[test]
    fn api_key_authenticates_with_configured_header() {
        let auth = ApiKeyAuth::new(
            "X-API-Key",
            "expected",
            serde_json::json!({"id": "123e4567-e89b-42d3-a456-426614174000"}),
            Vec::new(),
        )
        .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-api-key", HeaderValue::from_static("expected"));

        assert!(matches!(
            auth.authenticates(&headers, "/private"),
            ApiKeyDecision::Authenticated(_)
        ));
    }

    #[test]
    fn api_key_rejects_missing_or_incorrect_values() {
        let auth = ApiKeyAuth::new(
            "X-API-Key",
            "expected",
            serde_json::json!({"id": "123e4567-e89b-42d3-a456-426614174000"}),
            Vec::new(),
        )
        .unwrap();

        assert!(matches!(
            auth.authenticates(&HeaderMap::new(), "/private"),
            ApiKeyDecision::Rejected
        ));

        let mut headers = HeaderMap::new();
        headers.insert("x-api-key", HeaderValue::from_static("wrong"));
        assert!(matches!(
            auth.authenticates(&headers, "/private"),
            ApiKeyDecision::Rejected
        ));
    }

    #[test]
    fn public_path_patterns_skip_authentication() {
        let auth = ApiKeyAuth::new(
            "X-API-Key",
            "expected",
            serde_json::json!({"id": "123e4567-e89b-42d3-a456-426614174000"}),
            vec![
                "/health".to_string(),
                "/docs/*".to_string(),
                "/users/{id}".to_string(),
            ],
        )
        .unwrap();

        assert!(matches!(
            auth.authenticates(&HeaderMap::new(), "/health"),
            ApiKeyDecision::NotRequired
        ));
        assert!(matches!(
            auth.authenticates(&HeaderMap::new(), "/docs/swagger"),
            ApiKeyDecision::NotRequired
        ));
        assert!(matches!(
            auth.authenticates(&HeaderMap::new(), "/users/42"),
            ApiKeyDecision::NotRequired
        ));
    }
}
