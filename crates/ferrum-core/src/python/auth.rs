use super::conversion::{json_value_to_py, py_object_to_json};
use crate::json::{JsonMap, JsonValue};
use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use uuid::Uuid;

#[pyclass(name = "Identity")]
pub struct PyIdentity {
    id: Uuid,
    claims: JsonMap<String, JsonValue>,
}

#[pymethods]
impl PyIdentity {
    #[new]
    #[pyo3(signature = (id, claims=None))]
    fn new(id: &Bound<'_, PyAny>, claims: Option<&Bound<'_, PyAny>>) -> PyResult<Self> {
        let value = if let Ok(value) = id.extract::<String>() {
            value
        } else if id.is_instance(&id.py().import("uuid")?.getattr("UUID")?)? {
            id.str()?.to_str()?.to_owned()
        } else {
            return Err(PyTypeError::new_err(
                "identity id must be a UUID or UUID string",
            ));
        };
        let id = Uuid::parse_str(&value)
            .map_err(|error| PyValueError::new_err(format!("invalid identity UUID: {error}")))?;
        let claims = match claims {
            Some(value) => match py_object_to_json(value, 0)? {
                JsonValue::Object(claims) => claims,
                _ => return Err(PyValueError::new_err("identity claims must be a dict")),
            },
            None => JsonMap::new(),
        };
        Ok(Self { id, claims })
    }

    #[getter]
    fn id(&self) -> String {
        self.id.to_string()
    }

    #[getter]
    fn claims(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        json_value_to_py(py, &JsonValue::Object(self.claims.clone()))
    }

    fn to_dict(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        json_value_to_py(py, &self.as_json())
    }
}

impl PyIdentity {
    pub(super) fn as_json(&self) -> JsonValue {
        let mut claims = self.claims.clone();
        claims.insert("id".to_string(), JsonValue::String(self.id.to_string()));
        JsonValue::Object(claims)
    }
}
