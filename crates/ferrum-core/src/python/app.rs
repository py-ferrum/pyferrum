use super::auth::PyIdentity;
use super::handler::PyHandler;
use super::hooks::PythonHooks;
use super::runtime::{duration_from_seconds, init_tracing, PythonEventLoop};
use crate::request::Request as EngineRequest;
use crate::response::Response as EngineResponse;
use crate::{ApiKeyAuth, Handler, HandlerFuture, Router, Server, ServerConfig};
use bytes::Bytes;
use http::Method;
use pyo3::exceptions::{PyIOError, PyValueError};
use pyo3::prelude::*;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::Semaphore;

const SWAGGER_UI_HTML: &str = include_str!("swagger-ui/swagger_ui.html");
const SWAGGER_UI_BUNDLE: &[u8] = include_bytes!("swagger-ui/swagger-ui-bundle.js");
const SWAGGER_UI_CSS: &[u8] = include_bytes!("swagger-ui/swagger-ui.css");
const SWAGGER_UI_PRESET: &[u8] = include_bytes!("swagger-ui/swagger-ui-standalone-preset.js");

fn static_handler(body: Bytes, content_type: &'static str) -> Arc<dyn Handler> {
    Arc::new(move |_request: EngineRequest| {
        let response = EngineResponse::new(http::StatusCode::OK, body.clone(), content_type);
        Box::pin(async move { Ok(response) }) as HandlerFuture
    })
}

fn parse_openapi_yaml(yaml: &str) -> Result<serde_json::Value, String> {
    let document: serde_json::Value = serde_yaml_rust2::from_str(yaml)
        .map_err(|error| format!("invalid OpenAPI YAML: {error}"))?;
    if !document
        .get("openapi")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|version| version.starts_with("3."))
    {
        return Err("OpenAPI YAML must declare an OpenAPI 3 version".to_string());
    }
    if !document
        .get("paths")
        .is_some_and(serde_json::Value::is_object)
    {
        return Err("OpenAPI YAML must contain a paths object".to_string());
    }
    Ok(document)
}

fn merge_openapi_fragment(
    document: &mut serde_json::Value,
    fragment: serde_json::Value,
) -> Result<(), String> {
    let paths = fragment
        .get("paths")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| "route fragment must contain a paths object".to_string())?
        .clone();
    let components = fragment.get("components").cloned();

    let document_paths = document
        .get_mut("paths")
        .and_then(serde_json::Value::as_object_mut)
        .expect("validated OpenAPI document has a paths object");
    for (path, operations) in paths {
        if document_paths.contains_key(&path) {
            return Err(format!("duplicate OpenAPI path {path:?}"));
        }
        document_paths.insert(path, operations);
    }

    if let Some(components) = components {
        let components = components
            .as_object()
            .ok_or_else(|| "route fragment components must be an object".to_string())?;
        let document_components = document
            .as_object_mut()
            .expect("OpenAPI document must be an object")
            .entry("components")
            .or_insert_with(|| serde_json::json!({}))
            .as_object_mut()
            .ok_or_else(|| "OpenAPI components must be an object".to_string())?;
        for (section, entries) in components {
            let entries = entries.as_object().ok_or_else(|| {
                format!("route fragment component section {section:?} must be an object")
            })?;
            let document_entries = document_components
                .entry(section)
                .or_insert_with(|| serde_json::json!({}))
                .as_object_mut()
                .ok_or_else(|| {
                    format!("OpenAPI component section {section:?} must be an object")
                })?;
            for (name, value) in entries {
                if document_entries.contains_key(name) {
                    return Err(format!("duplicate OpenAPI component {section}.{name}"));
                }
                document_entries.insert(name.clone(), value.clone());
            }
        }
    }
    Ok(())
}

// ===========================================================================
// Ferrum — the main Python-facing app class
// ===========================================================================

/// The main app class. Users construct `Ferrum()` and register routes.
///
/// The decorator ergonomics (`.get(path)`, `.post(path)`, etc.) are added
/// by the pure-Python `pyferrum` package which subclasses this. The native
/// side exposes `_register` and `run`.
#[pyclass(name = "_Ferrum", subclass)]
pub struct PyApp {
    router: Router,
    config: ServerConfig,
    python_slots: Arc<Semaphore>,
    python_loop: Arc<PythonEventLoop>,
    request_hooks: Vec<Py<PyAny>>,
    response_hooks: Vec<Py<PyAny>>,
}

#[pymethods]
impl PyApp {
    #[new]
    #[pyo3(signature = (server_name="pyferrum/1.3.0".to_string(), max_python_in_flight=100))]
    fn new(py: Python<'_>, server_name: String, max_python_in_flight: usize) -> PyResult<Self> {
        if max_python_in_flight == 0 {
            return Err(PyValueError::new_err(
                "max_python_in_flight must be greater than zero",
            ));
        }

        Ok(PyApp {
            router: Router::new(),
            config: ServerConfig {
                server_name,
                ..Default::default()
            },
            python_slots: Arc::new(Semaphore::new(max_python_in_flight)),
            python_loop: PythonEventLoop::for_process(py)?,
            request_hooks: Vec::new(),
            response_hooks: Vec::new(),
        })
    }

    /// Register a handler. Called by the Python decorator wrappers.
    /// Returns the original function so it can be used as a decorator.
    fn _register(
        &mut self,
        py: Python<'_>,
        method: &str,
        path: &str,
        handler: Py<PyAny>,
    ) -> PyResult<Py<PyAny>> {
        let m = Method::from_bytes(method.as_bytes())
            .map_err(|e| PyValueError::new_err(format!("bad method {method:?}: {e}")))?;
        let py_handler: Arc<dyn Handler> = Arc::new(PyHandler::new(
            handler.clone_ref(py),
            Arc::clone(&self.python_slots),
            Arc::clone(&self.python_loop),
        ));
        self.router
            .add(m, path, py_handler)
            .map_err(|e| PyValueError::new_err(e.to_string()))?;
        Ok(handler)
    }

    fn _register_on_request(&mut self, py: Python<'_>, handler: Py<PyAny>) -> PyResult<()> {
        if !handler.bind(py).is_callable() {
            return Err(PyValueError::new_err("on_request handler must be callable"));
        }
        self.request_hooks.push(handler);
        Ok(())
    }

    fn _register_on_response(&mut self, py: Python<'_>, handler: Py<PyAny>) -> PyResult<()> {
        if !handler.bind(py).is_callable() {
            return Err(PyValueError::new_err(
                "on_response handler must be callable",
            ));
        }
        self.response_hooks.push(handler);
        Ok(())
    }

    fn _configure_api_key_auth(
        &mut self,
        py: Python<'_>,
        header: &str,
        secret: &str,
        identity: Py<PyIdentity>,
        public_paths: Vec<String>,
    ) -> PyResult<()> {
        if self.config.api_key_auth.is_some() {
            return Err(PyValueError::new_err(
                "API-key authentication is already configured",
            ));
        }
        let identity = identity.borrow(py).as_json();
        self.config.api_key_auth = Some(
            ApiKeyAuth::new(header, secret, identity, public_paths)
                .map_err(PyValueError::new_err)?,
        );
        Ok(())
    }

    fn _set_dev_docs_paths(&mut self, paths: Vec<String>) {
        self.config.dev_docs_paths = paths;
    }

    fn _load_native_routes(&mut self, library_path: &str) -> PyResult<()> {
        crate::plugins::register(&mut self.router, std::path::Path::new(library_path))
            .map_err(|error| PyIOError::new_err(error.to_string()))
    }

    fn _register_static_file(
        &mut self,
        method: &str,
        path: &str,
        file_path: &str,
        content_type: &str,
    ) -> PyResult<()> {
        let method = Method::from_bytes(method.as_bytes())
            .map_err(|e| PyValueError::new_err(format!("bad method {method:?}: {e}")))?;
        let body = std::fs::read(file_path).map_err(|e| {
            PyIOError::new_err(format!("cannot read static file {file_path:?}: {e}"))
        })?;
        let body = Bytes::from(body);
        http::HeaderValue::from_str(content_type)
            .map_err(|e| PyValueError::new_err(format!("invalid content type: {e}")))?;
        let content_type = content_type.to_string();
        let native_handler: Arc<dyn Handler> = Arc::new(move |_req: EngineRequest| {
            let response =
                EngineResponse::try_new(http::StatusCode::OK, body.clone(), &content_type)
                    .expect("validated content type");
            Box::pin(async move { Ok(response) }) as HandlerFuture
        });
        self.router
            .add(method, path, native_handler)
            .map_err(|e| PyValueError::new_err(e.to_string()))
    }

    fn _register_openapi_docs(&mut self, spec_file: &str) -> PyResult<Vec<String>> {
        let spec_path = Path::new(spec_file);
        let yaml = std::fs::read_to_string(spec_path).map_err(|error| {
            PyIOError::new_err(format!(
                "cannot read OpenAPI YAML file {spec_file:?}: {error}"
            ))
        })?;
        let mut document = parse_openapi_yaml(&yaml).map_err(PyValueError::new_err)?;
        let fragment_files = match document
            .as_object_mut()
            .expect("validated OpenAPI document must be an object")
            .remove("x-route-doc-files")
        {
            None => Vec::new(),
            Some(serde_json::Value::Array(files)) => files,
            Some(_) => {
                return Err(PyValueError::new_err(
                    "x-route-doc-files must be an array of relative YAML file paths",
                ))
            }
        };
        let base_dir = spec_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        for file in fragment_files {
            let file = file.as_str().ok_or_else(|| {
                PyValueError::new_err("x-route-doc-files entries must be strings")
            })?;
            let relative_path = Path::new(file);
            if relative_path.is_absolute() {
                return Err(PyValueError::new_err(
                    "x-route-doc-files entries must be relative to the OpenAPI file",
                ));
            }
            let fragment_path = base_dir.join(relative_path);
            let fragment_yaml = std::fs::read_to_string(&fragment_path).map_err(|error| {
                PyIOError::new_err(format!(
                    "cannot read OpenAPI route fragment {:?}: {error}",
                    fragment_path
                ))
            })?;
            let fragment: serde_json::Value =
                serde_yaml_rust2::from_str(&fragment_yaml).map_err(|error| {
                    PyValueError::new_err(format!(
                        "invalid OpenAPI route fragment {:?}: {error}",
                        fragment_path
                    ))
                })?;
            merge_openapi_fragment(&mut document, fragment).map_err(|error| {
                PyValueError::new_err(format!(
                    "invalid OpenAPI route fragment {:?}: {error}",
                    fragment_path
                ))
            })?;
        }
        let spec = serde_json::to_vec(&document)
            .map(Bytes::from)
            .map_err(|error| {
                PyValueError::new_err(format!("cannot serialize OpenAPI document: {error}"))
            })?;
        let routes = [
            ("/docs.json", spec, "application/json; charset=utf-8"),
            (
                "/swagger",
                Bytes::from_static(SWAGGER_UI_HTML.as_bytes()),
                "text/html; charset=utf-8",
            ),
            (
                "/swagger-ui-bundle.js",
                Bytes::from_static(SWAGGER_UI_BUNDLE),
                "text/javascript; charset=utf-8",
            ),
            (
                "/swagger-ui-standalone-preset.js",
                Bytes::from_static(SWAGGER_UI_PRESET),
                "text/javascript; charset=utf-8",
            ),
            (
                "/swagger-ui.css",
                Bytes::from_static(SWAGGER_UI_CSS),
                "text/css; charset=utf-8",
            ),
        ];
        if let Some((path, _, _)) = routes
            .iter()
            .find(|(path, _, _)| self.router.has_route(&Method::GET, path))
        {
            return Err(PyValueError::new_err(format!("route conflict: GET {path}")));
        }

        let paths = routes.iter().map(|(path, _, _)| path.to_string()).collect();
        for (path, body, content_type) in routes {
            self.router
                .add(Method::GET, path, static_handler(body, content_type))
                .map_err(|error| PyValueError::new_err(error.to_string()))?;
        }
        Ok(paths)
    }

    fn _register_redirect(&mut self, path: &str, location: &str, status_code: u16) -> PyResult<()> {
        let status = http::StatusCode::from_u16(status_code)
            .map_err(|e| PyValueError::new_err(format!("invalid redirect status: {e}")))?;
        if !status.is_redirection() {
            return Err(PyValueError::new_err(
                "redirect status must be in the 3xx range",
            ));
        }
        let location = location.to_string();
        http::HeaderValue::from_str(&location)
            .map_err(|e| PyValueError::new_err(format!("invalid redirect location: {e}")))?;
        let native_handler: Arc<dyn Handler> = Arc::new(move |_req: EngineRequest| {
            let response = EngineResponse::try_new(status, Bytes::new(), "text/plain")
                .expect("internal content type")
                .try_with_header("location", &location)
                .expect("redirect location validated");
            Box::pin(async move { Ok(response) }) as HandlerFuture
        });
        self.router
            .add(Method::GET, path, native_handler)
            .map_err(|e| PyValueError::new_err(e.to_string()))
    }

    /// Return the number of routes currently registered on this application as an int.
    ///
    /// Routes are moved into the server when it starts; after `run` returns,
    /// this count reflects the remaining application router.
    fn route_count(&self) -> usize {
        self.router.len()
    }

    /// Run the server. Blocks the calling thread.
    #[allow(clippy::too_many_arguments)]
    #[pyo3(signature = (
        host=None,
        port=None,
        request_timeout_seconds=None,
        body_timeout_seconds=None,
        shutdown_timeout_seconds=None,
        security_headers_enabled=true,
        cors_enabled=false,
        cors_allowed_origins=None,
        cors_allowed_methods=None,
        cors_allowed_headers=None,
        cors_exposed_headers=None,
        cors_allow_credentials=false,
        cors_max_age=86400,
        rate_limit_requests=0,
        rate_limit_window_seconds=60.0,
        max_rate_limit_clients=10000,
        max_header_size=None,
        max_header_count=None,
        max_in_flight_requests=1000,
        trusted_proxy_hosts=None,
        tls_cert_file=None,
        tls_key_file=None,
        tls_handshake_timeout_seconds=10.0,
        reuse_port=false,
        request_logging=false,
        compression_enabled=true,
        compression_threshold=1024,
        metrics_enabled=true,
        connection_timeout_seconds=120.0
    ))]
    fn run(
        &mut self,
        py: Python<'_>,
        host: Option<&str>,
        port: Option<u16>,
        request_timeout_seconds: Option<f64>,
        body_timeout_seconds: Option<f64>,
        shutdown_timeout_seconds: Option<f64>,
        security_headers_enabled: bool,
        cors_enabled: bool,
        cors_allowed_origins: Option<Vec<String>>,
        cors_allowed_methods: Option<Vec<String>>,
        cors_allowed_headers: Option<Vec<String>>,
        cors_exposed_headers: Option<Vec<String>>,
        cors_allow_credentials: bool,
        cors_max_age: u32,
        rate_limit_requests: u32,
        rate_limit_window_seconds: f64,
        max_rate_limit_clients: usize,
        max_header_size: Option<usize>,
        max_header_count: Option<usize>,
        max_in_flight_requests: usize,
        trusted_proxy_hosts: Option<Vec<String>>,
        tls_cert_file: Option<&str>,
        tls_key_file: Option<&str>,
        tls_handshake_timeout_seconds: f64,
        reuse_port: bool,
        request_logging: bool,
        compression_enabled: bool,
        compression_threshold: usize,
        metrics_enabled: bool,
        connection_timeout_seconds: f64,
    ) -> PyResult<()> {
        init_tracing();
        let mut config = self.config.clone();
        if let Some(h) = host {
            config.host = h.to_string();
        }
        if let Some(p) = port {
            config.port = p;
        }
        if let Some(seconds) = request_timeout_seconds {
            config.request_timeout = duration_from_seconds(seconds, "request_timeout_seconds")?;
        }
        if let Some(seconds) = body_timeout_seconds {
            config.body_timeout = duration_from_seconds(seconds, "body_timeout_seconds")?;
        }
        if let Some(seconds) = shutdown_timeout_seconds {
            config.shutdown_timeout = duration_from_seconds(seconds, "shutdown_timeout_seconds")?;
        }
        config.security_headers_enabled = security_headers_enabled;
        config.cors_enabled = cors_enabled;
        if let Some(origins) = cors_allowed_origins {
            for origin in &origins {
                if origin.trim().is_empty() {
                    return Err(PyValueError::new_err(
                        "cors_allowed_origins cannot contain an empty origin",
                    ));
                }
            }
            config.cors_allowed_origins = origins;
        }
        if let Some(methods) = cors_allowed_methods {
            if methods.is_empty() {
                return Err(PyValueError::new_err(
                    "cors_allowed_methods cannot be empty",
                ));
            }
            config.cors_allowed_methods = methods
                .iter()
                .map(|method| method.trim().to_uppercase())
                .collect();
        }
        if let Some(headers) = cors_allowed_headers {
            if headers.is_empty() {
                return Err(PyValueError::new_err(
                    "cors_allowed_headers cannot be empty",
                ));
            }
            config.cors_allowed_headers = headers
                .iter()
                .map(|header| header.trim().to_string())
                .collect();
        }
        if let Some(headers) = cors_exposed_headers {
            config.cors_exposed_headers = headers;
        }
        config.cors_allow_credentials = cors_allow_credentials;
        config.cors_max_age = cors_max_age;
        config.rate_limit_requests = rate_limit_requests;
        config.max_rate_limit_clients = max_rate_limit_clients;
        if rate_limit_requests > 0 && max_rate_limit_clients == 0 {
            return Err(PyValueError::new_err(
                "max_rate_limit_clients must be greater than zero",
            ));
        }
        if rate_limit_requests > 0 {
            config.rate_limit_window =
                duration_from_seconds(rate_limit_window_seconds, "rate_limit_window_seconds")?;
        }
        if let Some(max_header_size) = max_header_size {
            if max_header_size == 0 {
                return Err(PyValueError::new_err(
                    "max_header_size must be greater than zero",
                ));
            }
            config.max_header_size = max_header_size;
        }
        if let Some(max_header_count) = max_header_count {
            if max_header_count == 0 {
                return Err(PyValueError::new_err(
                    "max_header_count must be greater than zero",
                ));
            }
            config.max_header_count = max_header_count;
        }
        config.max_in_flight_requests = max_in_flight_requests;
        if let Some(hosts) = trusted_proxy_hosts {
            config.trusted_proxies = hosts
                .iter()
                .map(|host| {
                    host.parse::<IpAddr>().map_err(|_| {
                        PyValueError::new_err(format!("invalid trusted proxy IP: {host}"))
                    })
                })
                .collect::<PyResult<Vec<_>>>()?;
        }
        config.tls_cert_file = tls_cert_file.map(PathBuf::from);
        config.tls_key_file = tls_key_file.map(PathBuf::from);
        config.tls_handshake_timeout = duration_from_seconds(
            tls_handshake_timeout_seconds,
            "tls_handshake_timeout_seconds",
        )?;
        config.reuse_port = reuse_port;
        config.request_logging = request_logging;
        config.compression_enabled = compression_enabled;
        config.compression_threshold = compression_threshold;
        config.metrics_enabled = metrics_enabled;
        config.connection_timeout =
            duration_from_seconds(connection_timeout_seconds, "connection_timeout_seconds")?;
        let router = std::mem::take(&mut self.router);
        let hooks = Arc::new(PythonHooks::new(
            std::mem::take(&mut self.request_hooks),
            std::mem::take(&mut self.response_hooks),
            Arc::clone(&self.python_slots),
            Arc::clone(&self.python_loop),
        ));
        let server = Server::new(router, config).with_request_hooks(hooks);
        pyo3_async_runtimes::tokio::run(py, async move {
            server
                .serve()
                .await
                .map_err(|e| PyIOError::new_err(e.to_string()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{merge_openapi_fragment, parse_openapi_yaml};

    #[test]
    fn parses_openapi_yaml_into_json() {
        let spec = parse_openapi_yaml(
            r#"
openapi: 3.1.0
info:
  title: Example
  version: 1.0.0
paths:
  /health:
    get:
      responses:
        "200":
          description: Healthy
"#,
        )
        .unwrap();
        assert_eq!(spec["openapi"], "3.1.0");
        assert_eq!(
            spec["paths"]["/health"]["get"]["responses"]["200"]["description"],
            "Healthy"
        );
    }

    #[test]
    fn merges_route_fragment_paths_and_components() {
        let mut document =
            parse_openapi_yaml("openapi: 3.1.0\ninfo: {title: Example, version: 1}\npaths: {}\n")
                .unwrap();
        let fragment: serde_json::Value = serde_yaml_rust2::from_str(
            r#"
paths:
  /health:
    get:
      responses:
        "200":
          description: Healthy
components:
  schemas:
    Health:
      type: object
"#,
        )
        .unwrap();

        merge_openapi_fragment(&mut document, fragment).unwrap();

        assert_eq!(
            document["paths"]["/health"]["get"]["responses"]["200"]["description"],
            "Healthy"
        );
        assert_eq!(
            document["components"]["schemas"]["Health"]["type"],
            "object"
        );
    }

    #[test]
    fn rejects_invalid_or_duplicate_route_fragments() {
        let mut document =
            parse_openapi_yaml("openapi: 3.1.0\ninfo: {title: Example, version: 1}\npaths: {}\n")
                .unwrap();
        let missing_paths: serde_json::Value =
            serde_yaml_rust2::from_str("components: {}").unwrap();
        assert!(merge_openapi_fragment(&mut document, missing_paths).is_err());

        let duplicate_path: serde_json::Value =
            serde_yaml_rust2::from_str("paths:\n  /health: {}\n").unwrap();
        merge_openapi_fragment(&mut document, duplicate_path.clone()).unwrap();
        assert!(merge_openapi_fragment(&mut document, duplicate_path).is_err());
    }

    #[test]
    fn rejects_invalid_or_incomplete_openapi_yaml() {
        assert!(parse_openapi_yaml("openapi: [").is_err());
        assert!(parse_openapi_yaml("paths: {}").is_err());
        assert!(parse_openapi_yaml("openapi: 3.1.0").is_err());
        assert!(parse_openapi_yaml("openapi: 2.0\npaths: {}").is_err());
    }
}
