mod app;
mod auth;
mod conversion;
mod handler;
mod hooks;
mod request;
mod response;
mod runtime;

use pyo3::prelude::*;

pub use app::PyApp;
pub use auth::PyIdentity;
pub use request::PyRequest;
pub use response::{PyResponse, PyResponseContext, PyServerSentEvent, PyStreamingResponse};

pub(crate) fn register(module: &Bound<'_, pyo3::types::PyModule>) -> PyResult<()> {
    module.add_class::<PyRequest>()?;
    module.add_class::<PyResponse>()?;
    module.add_class::<PyStreamingResponse>()?;
    module.add_class::<PyServerSentEvent>()?;
    module.add_class::<PyResponseContext>()?;
    module.add_class::<PyApp>()?;
    module.add_class::<PyIdentity>()?;
    module.setattr("__version__", env!("CARGO_PKG_VERSION"))?;
    module.setattr(
        "__doc__",
        "pyferrum native module — Rust-core HTTP engine for Python.",
    )?;
    Ok(())
}
