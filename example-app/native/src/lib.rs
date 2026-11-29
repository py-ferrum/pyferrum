use pyferrum_sdk::{export_routes, Request, Response};

fn health(_request: &Request) -> Response {
    Response::json(r#"{"status":"healthy"}"#)
}

fn liveness(_request: &Request) -> Response {
    Response::json(r#"{"status":"alive"}"#)
}

fn readiness(_request: &Request) -> Response {
    Response::json(r#"{"status":"ready"}"#)
}

fn identity(request: &Request) -> Response {
    match &request.identity {
        Some(identity) => Response::json(identity.to_string()),
        None => Response::json("null"),
    }
}

export_routes!(
    ("GET", "/healthz", health),
    ("GET", "/livez", liveness),
    ("GET", "/readyz", readiness),
    ("GET", "/native-identity", identity),
);
