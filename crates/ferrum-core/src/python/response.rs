use super::conversion::py_object_to_json;
use super::runtime::PythonEventLoop;
use crate::response::Response as EngineResponse;
use crate::response::ResponseBody;
use bytes::Bytes;
use futures_util::stream::unfold;
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use http_body_util::StreamBody;
use pyo3::exceptions::{PyStopAsyncIteration, PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

fn set_header(headers: &mut HashMap<String, String>, name: &str, value: &str) {
    headers.retain(|key, _| !key.eq_ignore_ascii_case(name));
    headers.insert(name.to_string(), value.to_string());
}

fn percent_encode_utf8(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

fn encode_sse_text(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut fields = Vec::new();
    for line in text.split('\n') {
        fields.push(format!("data: {line}"));
    }
    format!("{}\n\n", fields.join("\n"))
}

// ===========================================================================
// Python-visible Response
// ===========================================================================

/// A Python-visible HTTP response. Users construct this when they need
/// custom status codes, headers, or content types. For the common case
/// (return a dict, get JSON), no `Response` is needed — the handler can
/// just `return {"foo": "bar"}`.
#[pyclass(name = "Response", subclass)]
pub struct PyResponse {
    status_code: u16,
    headers: HashMap<String, String>,
    body: Vec<u8>,
    content_type: String,
}

#[pymethods]
impl PyResponse {
    #[new]
    #[pyo3(signature = (body, status_code=200, content_type="application/json", headers=None))]
    fn new(
        body: Vec<u8>,
        status_code: u16,
        content_type: &str,
        headers: Option<HashMap<String, String>>,
    ) -> Self {
        PyResponse {
            status_code,
            headers: headers.unwrap_or_default(),
            body,
            content_type: content_type.to_string(),
        }
    }

    /// Convenience: build a JSON response from any JSON-serializable Python object.
    #[staticmethod]
    #[pyo3(signature = (data, status_code=200, headers=None))]
    fn json(
        _py: Python<'_>,
        data: &Bound<'_, PyAny>,
        status_code: u16,
        headers: Option<HashMap<String, String>>,
    ) -> PyResult<Self> {
        let value = py_object_to_json(data, 0)?;
        let json_bytes = crate::json::serialize_pretty(&value)
            .map_err(|e| PyValueError::new_err(format!("cannot serialize JSON: {e}")))?;
        Ok(PyResponse {
            status_code,
            headers: headers.unwrap_or_default(),
            body: json_bytes,
            content_type: "application/json; charset=utf-8".to_string(),
        })
    }

    /// Convenience: build a text response.
    #[staticmethod]
    #[pyo3(signature = (text, status_code=200, headers=None))]
    fn text(text: &str, status_code: u16, headers: Option<HashMap<String, String>>) -> Self {
        PyResponse {
            status_code,
            headers: headers.unwrap_or_default(),
            body: text.as_bytes().to_vec(),
            content_type: "text/plain; charset=utf-8".to_string(),
        }
    }

    #[staticmethod]
    #[pyo3(signature = (html, status_code=200, headers=None))]
    fn html(html: &str, status_code: u16, headers: Option<HashMap<String, String>>) -> Self {
        PyResponse {
            status_code,
            headers: headers.unwrap_or_default(),
            body: html.as_bytes().to_vec(),
            content_type: "text/html; charset=utf-8".to_string(),
        }
    }

    #[staticmethod]
    #[pyo3(signature = (xml, status_code=200, headers=None))]
    fn xml(xml: &str, status_code: u16, headers: Option<HashMap<String, String>>) -> Self {
        PyResponse {
            status_code,
            headers: headers.unwrap_or_default(),
            body: xml.as_bytes().to_vec(),
            content_type: "application/xml; charset=utf-8".to_string(),
        }
    }

    #[staticmethod]
    #[pyo3(signature = (rows, status_code=200, headers=None))]
    fn csv(
        rows: &Bound<'_, PyAny>,
        status_code: u16,
        headers: Option<HashMap<String, String>>,
    ) -> PyResult<Self> {
        let mut writer = csv::WriterBuilder::new()
            .has_headers(false)
            .flexible(true)
            .terminator(csv::Terminator::CRLF)
            .from_writer(Vec::new());
        for row in rows.try_iter()? {
            let row = row?;
            let mut record = Vec::<String>::new();
            for value in row.try_iter()? {
                let value = value?;
                let text = if value.is_none() {
                    String::new()
                } else {
                    value.str()?.to_str()?.to_string()
                };
                record.push(text);
            }
            writer
                .write_record(record)
                .map_err(|error| PyValueError::new_err(format!("cannot serialize CSV: {error}")))?;
        }
        let body = writer
            .into_inner()
            .map_err(|error| PyValueError::new_err(format!("cannot serialize CSV: {error}")))?;
        Ok(PyResponse {
            status_code,
            headers: headers.unwrap_or_default(),
            body,
            content_type: "text/csv; charset=utf-8".to_string(),
        })
    }

    #[staticmethod]
    #[pyo3(signature = (path, filename=None, content_type=None, status_code=200, headers=None))]
    fn file(
        py: Python<'_>,
        path: &Bound<'_, PyAny>,
        filename: Option<String>,
        content_type: Option<String>,
        status_code: u16,
        headers: Option<HashMap<String, String>>,
    ) -> PyResult<Self> {
        let os = py.import("os")?;
        let fspath = os.call_method1("fspath", (path,))?;
        let path = fspath.extract::<String>()?;
        let file_path = Path::new(&path);
        let download_name = match filename {
            Some(name) => name,
            None => file_path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default()
                .to_string(),
        };
        if download_name.is_empty()
            || download_name == "."
            || download_name == ".."
            || download_name.chars().any(|character| {
                character == '/' || character == '\\' || character < ' ' || character == '\u{7f}'
            })
        {
            return Err(PyValueError::new_err(
                "filename must be a non-empty filename without path separators or controls",
            ));
        }
        let fallback = download_name
            .chars()
            .map(|character| {
                if character.is_ascii() {
                    if character == '"' {
                        "\\\"".to_string()
                    } else {
                        character.to_string()
                    }
                } else {
                    "?".to_string()
                }
            })
            .collect::<String>();
        let encoded_name = percent_encode_utf8(&download_name);
        let disposition =
            format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded_name}");
        let media_type = content_type.unwrap_or_else(|| {
            mime_guess::from_path(file_path)
                .first_or_octet_stream()
                .essence_str()
                .to_string()
        });
        let body = std::fs::read(file_path).map_err(PyErr::from)?;
        let mut response_headers = headers.unwrap_or_default();
        set_header(&mut response_headers, "Content-Disposition", &disposition);
        Ok(PyResponse {
            status_code,
            headers: response_headers,
            body,
            content_type: media_type,
        })
    }

    #[staticmethod]
    #[pyo3(signature = (location, status_code=302, headers=None))]
    fn redirect(
        location: &str,
        status_code: u16,
        headers: Option<HashMap<String, String>>,
    ) -> PyResult<Self> {
        if !matches!(status_code, 301 | 302 | 303 | 307 | 308) {
            return Err(PyValueError::new_err(
                "redirect status must be 301, 302, 303, 307, or 308",
            ));
        }
        if location.is_empty()
            || location
                .chars()
                .any(|character| character < ' ' || character == '\u{7f}')
        {
            return Err(PyValueError::new_err(
                "redirect location must be non-empty and contain no control characters",
            ));
        }
        let mut response_headers = headers.unwrap_or_default();
        set_header(&mut response_headers, "Location", location);
        Ok(PyResponse {
            status_code,
            headers: response_headers,
            body: Vec::new(),
            content_type: "text/plain; charset=utf-8".to_string(),
        })
    }

    #[staticmethod]
    #[pyo3(signature = (source, status_code=200, headers=None))]
    fn event_source(
        source: Py<PyAny>,
        status_code: u16,
        headers: Option<HashMap<String, String>>,
    ) -> PyStreamingResponse {
        let mut response_headers = headers.unwrap_or_default();
        if !response_headers
            .keys()
            .any(|name| name.eq_ignore_ascii_case("cache-control"))
        {
            response_headers.insert("Cache-Control".to_string(), "no-cache".to_string());
        }
        PyStreamingResponse {
            source,
            status_code,
            headers: response_headers,
            content_type: "text/event-stream; charset=utf-8".to_string(),
        }
    }

    #[getter]
    fn status_code(&self) -> u16 {
        self.status_code
    }

    #[getter]
    fn body(&self) -> &[u8] {
        &self.body
    }

    #[getter]
    fn content_type(&self) -> &str {
        &self.content_type
    }

    #[getter]
    fn headers(&self) -> &HashMap<String, String> {
        &self.headers
    }
}

#[pyclass(name = "ResponseContext")]
pub struct PyResponseContext {
    status_code: u16,
    headers: Py<PyDict>,
    original_headers: HeaderMap,
}

#[pymethods]
impl PyResponseContext {
    #[getter]
    fn status_code(&self) -> u16 {
        self.status_code
    }

    #[setter]
    fn set_status_code(&mut self, status_code: u16) -> PyResult<()> {
        StatusCode::from_u16(status_code)
            .map_err(|error| PyValueError::new_err(format!("invalid response status: {error}")))?;
        self.status_code = status_code;
        Ok(())
    }

    #[getter]
    fn headers(&self, py: Python<'_>) -> Py<PyDict> {
        self.headers.clone_ref(py)
    }
}

impl PyResponseContext {
    pub(super) fn from_engine(py: Python<'_>, response: &EngineResponse) -> PyResult<Self> {
        let headers = PyDict::new(py);
        let mut visible_headers = HashMap::<String, Vec<String>>::new();
        for (name, value) in response.headers.iter() {
            if let Ok(value) = value.to_str() {
                visible_headers
                    .entry(name.as_str().to_string())
                    .or_default()
                    .push(value.to_string());
            }
        }
        for (name, values) in visible_headers {
            headers.set_item(name, values.join(", "))?;
        }
        Ok(Self {
            status_code: response.status.as_u16(),
            headers: headers.unbind(),
            original_headers: response.headers.clone(),
        })
    }

    pub(super) fn apply_to_engine(
        &self,
        py: Python<'_>,
        response: &mut EngineResponse,
    ) -> PyResult<()> {
        response.status = StatusCode::from_u16(self.status_code)
            .map_err(|error| PyValueError::new_err(format!("invalid response status: {error}")))?;

        let mut current_headers = HashMap::<String, String>::new();
        for (name, value) in self.headers.bind(py).iter() {
            let name: String = name.extract()?;
            let value: String = value.extract()?;
            let header_name = HeaderName::from_bytes(name.as_bytes()).map_err(|error| {
                PyValueError::new_err(format!("invalid response header name {name:?}: {error}"))
            })?;
            if current_headers
                .insert(header_name.as_str().to_string(), value)
                .is_some()
            {
                return Err(PyValueError::new_err(format!(
                    "response headers contain duplicate case-insensitive name {name:?}"
                )));
            }
        }

        let mut original_headers = HashMap::<String, Vec<String>>::new();
        for (name, value) in self.original_headers.iter() {
            if let Ok(value) = value.to_str() {
                original_headers
                    .entry(name.as_str().to_string())
                    .or_default()
                    .push(value.to_string());
            }
        }

        for (name, original_values) in &original_headers {
            let original_value = original_values.join(", ");
            if current_headers.get(name) != Some(&original_value) {
                response.headers.remove(name);
                if let Some(value) = current_headers.get(name) {
                    response.headers.insert(
                        HeaderName::from_bytes(name.as_bytes()).expect("validated header name"),
                        HeaderValue::from_str(value).map_err(|error| {
                            PyValueError::new_err(format!(
                                "invalid value for response header {name}: {error}"
                            ))
                        })?,
                    );
                }
            }
        }

        for (name, value) in &current_headers {
            if !original_headers.contains_key(name) {
                response.headers.insert(
                    HeaderName::from_bytes(name.as_bytes()).expect("validated header name"),
                    HeaderValue::from_str(value).map_err(|error| {
                        PyValueError::new_err(format!(
                            "invalid value for response header {name}: {error}"
                        ))
                    })?,
                );
            }
        }
        Ok(())
    }
}

#[pyclass(name = "ServerSentEvent")]
pub struct PyServerSentEvent {
    data: String,
    event: Option<String>,
    id: Option<String>,
    retry: Option<Py<PyAny>>,
}

#[pymethods]
impl PyServerSentEvent {
    #[new]
    #[pyo3(signature = (data, event=None, id=None, retry=None))]
    fn new(
        py: Python<'_>,
        data: String,
        event: Option<String>,
        id: Option<String>,
        retry: Option<Py<PyAny>>,
    ) -> Self {
        Self {
            data,
            event,
            id,
            retry: retry.map(|value| value.clone_ref(py)),
        }
    }

    #[getter]
    fn data(&self) -> &str {
        &self.data
    }

    #[getter]
    fn event(&self) -> Option<&str> {
        self.event.as_deref()
    }

    #[getter]
    fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }

    #[getter]
    fn retry(&self, py: Python<'_>) -> Option<Py<PyAny>> {
        self.retry.as_ref().map(|value| value.clone_ref(py))
    }

    fn encode(&self, py: Python<'_>) -> PyResult<String> {
        let mut fields = Vec::new();
        for (name, value) in [("event", self.event.as_deref()), ("id", self.id.as_deref())] {
            if let Some(value) = value {
                if value
                    .chars()
                    .any(|character| character == '\r' || character == '\n' || character == '\0')
                {
                    return Err(PyValueError::new_err(format!(
                        "SSE {name} must not contain CR, LF, or NUL"
                    )));
                }
                fields.push(format!("{name}: {value}"));
            }
        }
        if let Some(retry) = &self.retry {
            let retry = retry.bind(py);
            if retry.is_instance_of::<PyBool>() {
                return Err(PyValueError::new_err(
                    "SSE retry must be a non-negative integer",
                ));
            }
            let retry: i64 = retry
                .extract()
                .map_err(|_| PyValueError::new_err("SSE retry must be a non-negative integer"))?;
            if retry < 0 {
                return Err(PyValueError::new_err(
                    "SSE retry must be a non-negative integer",
                ));
            }
            fields.push(format!("retry: {retry}"));
        }
        let data = self.data.replace("\r\n", "\n").replace('\r', "\n");
        for line in data.split('\n') {
            fields.push(format!("data: {line}"));
        }
        Ok(format!("{}\n\n", fields.join("\n")))
    }
}

#[pyclass(name = "StreamingResponse", subclass)]
pub struct PyStreamingResponse {
    source: Py<PyAny>,
    status_code: u16,
    headers: HashMap<String, String>,
    content_type: String,
}

#[pymethods]
impl PyStreamingResponse {
    #[new]
    #[pyo3(signature = (source, status_code=200, content_type="application/octet-stream", headers=None))]
    fn new(
        source: Py<PyAny>,
        status_code: u16,
        content_type: &str,
        headers: Option<HashMap<String, String>>,
    ) -> Self {
        PyStreamingResponse {
            source,
            status_code,
            headers: headers.unwrap_or_default(),
            content_type: content_type.to_string(),
        }
    }
}

/// Convert a Python return value into a Rust `EngineResponse`.
///
/// Supported:
/// - `Response` instance (constructed via `Response(...)` or `Response.json(...)`)
/// - `dict`, `list`, and tuple -> JSON-serialized in Rust with `serde_json`
/// - `str` -> text/plain
/// - `bytes` -> application/octet-stream
/// - Unsupported Python objects return an error rather than using Python JSON.
pub(super) fn pyobj_to_response(
    py: Python<'_>,
    obj: &Py<PyAny>,
    python_loop: &Arc<PythonEventLoop>,
) -> PyResult<EngineResponse> {
    let bound = obj.bind(py);

    if let Ok(response) = bound.extract::<Py<PyStreamingResponse>>() {
        let borrowed = response.borrow(py);
        let status = http::StatusCode::from_u16(borrowed.status_code)
            .map_err(|e| PyValueError::new_err(format!("invalid response status: {e}")))?;
        let source = borrowed.source.clone_ref(py);
        let is_event_source = borrowed.content_type == "text/event-stream; charset=utf-8";
        let (sender, receiver) = tokio::sync::mpsc::channel::<
            Result<hyper::body::Frame<Bytes>, crate::response::BodyError>,
        >(8);
        let stream_loop = Arc::clone(python_loop);
        tokio::task::spawn_blocking(move || {
            let result = Python::attach(|py| -> PyResult<()> {
                let iterator = source.bind(py).call_method0("__aiter__")?;
                loop {
                    if sender.is_closed() {
                        break;
                    }
                    let awaitable = iterator.call_method0("__anext__")?;
                    let chunk = match stream_loop
                        .run_coroutine(py, awaitable.into(), || sender.is_closed())
                    {
                        Ok(chunk) => chunk,
                        Err(error) if error.is_instance_of::<PyStopAsyncIteration>(py) => break,
                        Err(error) => return Err(error),
                    };
                    let bound_chunk = chunk.bind(py);
                    let bytes = if let Ok(event) = bound_chunk.extract::<Py<PyServerSentEvent>>() {
                        Bytes::from(event.borrow(py).encode(py)?.into_bytes())
                    } else if let Ok(bytes) = bound_chunk.extract::<Vec<u8>>() {
                        if is_event_source {
                            return Err(PyTypeError::new_err(
                                "SSE events must be strings or ServerSentEvent instances",
                            ));
                        }
                        Bytes::from(bytes)
                    } else if let Ok(text) = bound_chunk.extract::<String>() {
                        if is_event_source {
                            Bytes::from(encode_sse_text(&text).into_bytes())
                        } else {
                            Bytes::from(text)
                        }
                    } else {
                        if is_event_source {
                            return Err(PyTypeError::new_err(
                                "SSE events must be strings or ServerSentEvent instances",
                            ));
                        }
                        return Err(PyValueError::new_err("stream chunks must be bytes or str"));
                    };
                    if sender
                        .blocking_send(Ok(hyper::body::Frame::data(bytes)))
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(())
            });
            if let Err(error) = result {
                let error: crate::response::BodyError = error.to_string().into();
                let _ = sender.blocking_send(Err(error));
            }
        });

        let stream = unfold(receiver, |mut receiver| async {
            receiver.recv().await.map(|item| (item, receiver))
        });
        let body = ResponseBody::new(StreamBody::new(stream));
        let mut response = EngineResponse::try_stream(status, body, &borrowed.content_type)
            .map_err(|e| PyValueError::new_err(e.to_string()))?;
        for (name, value) in &borrowed.headers {
            response = response
                .try_with_header(name, value)
                .map_err(PyValueError::new_err)?;
        }
        return Ok(response);
    }

    // 1. Response instance?
    if let Ok(r) = bound.extract::<Py<PyResponse>>() {
        let borrowed = r.borrow(py);
        let status = http::StatusCode::from_u16(borrowed.status_code)
            .map_err(|e| PyValueError::new_err(format!("invalid response status: {e}")))?;
        let mut resp = EngineResponse::try_new(
            status,
            Bytes::from(borrowed.body.clone()),
            &borrowed.content_type,
        )
        .map_err(|e| PyValueError::new_err(e.to_string()))?;
        for (k, v) in borrowed.headers.iter() {
            resp = resp.try_with_header(k, v).map_err(PyValueError::new_err)?;
        }
        return Ok(resp);
    }

    // 2. str?
    if let Ok(s) = bound.extract::<String>() {
        return Ok(EngineResponse::text(s));
    }

    // 3. bytes?
    if let Ok(b) = bound.extract::<Vec<u8>>() {
        return Ok(EngineResponse::ok(
            Bytes::from(b),
            "application/octet-stream",
        ));
    }

    // 4. Default: JSON-serialize.
    let value = py_object_to_json(bound, 0)?;
    let json_bytes = crate::json::serialize_pretty(&value)
        .map_err(|e| PyValueError::new_err(format!("cannot serialize JSON: {e}")))?;
    Ok(EngineResponse::json(Bytes::from(json_bytes)))
}
