use super::auth::PyIdentity;
use super::request::PyRequest;
use super::response::{pyobj_to_response, PyResponseContext};
use super::runtime::{CancelOnDrop, PythonEventLoop};
use crate::request::Request as EngineRequest;
use crate::response::Response as EngineResponse;
use crate::server::{HookError, HookFuture, RequestHookOutcome, RequestHooks};
use pyo3::prelude::*;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::Semaphore;

pub struct PythonHooks {
    request_hooks: Arc<Vec<Py<PyAny>>>,
    response_hooks: Arc<Vec<Py<PyAny>>>,
    python_slots: Arc<Semaphore>,
    python_loop: Arc<PythonEventLoop>,
}

impl PythonHooks {
    pub(super) fn new(
        request_hooks: Vec<Py<PyAny>>,
        response_hooks: Vec<Py<PyAny>>,
        python_slots: Arc<Semaphore>,
        python_loop: Arc<PythonEventLoop>,
    ) -> Self {
        Self {
            request_hooks: Arc::new(request_hooks),
            response_hooks: Arc::new(response_hooks),
            python_slots,
            python_loop,
        }
    }
}

impl RequestHooks for PythonHooks {
    fn on_request(&self, mut request: EngineRequest) -> HookFuture<RequestHookOutcome> {
        if self.request_hooks.is_empty() {
            return Box::pin(async { Ok(RequestHookOutcome::Continue(None)) });
        }

        let callbacks = Arc::clone(&self.request_hooks);
        let python_slots = Arc::clone(&self.python_slots);
        let python_loop = Arc::clone(&self.python_loop);
        Box::pin(async move {
            let permit = match python_slots.try_acquire_owned() {
                Ok(permit) => permit,
                Err(_) => {
                    tracing::warn!("Python request-hook concurrency limit reached");
                    return Ok(RequestHookOutcome::Respond(
                        EngineResponse::service_unavailable(),
                        request.identity,
                    ));
                }
            };
            let cancelled = Arc::new(AtomicBool::new(false));
            let worker_cancelled = Arc::clone(&cancelled);
            let future = async move {
                let result = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    Python::attach(|py| -> PyResult<RequestHookOutcome> {
                        for callback in callbacks.iter() {
                            let py_request = Py::new(py, PyRequest::from_engine(request.clone())?)?;
                            let value = callback.as_ref().call1(py, (py_request,))?;
                            let value =
                                resolve_awaitable(py, value, &python_loop, &worker_cancelled)?;
                            let bound = value.bind(py);

                            if bound.is_none() {
                                continue;
                            }
                            if let Ok(identity) = bound.extract::<Py<PyIdentity>>() {
                                request.identity = Some(identity.borrow(py).as_json());
                                continue;
                            }

                            let response = pyobj_to_response(py, &value, &python_loop)?;
                            return Ok(RequestHookOutcome::Respond(response, request.identity));
                        }
                        Ok(RequestHookOutcome::Continue(request.identity))
                    })
                })
                .await
                .map_err(|error| hook_error(error.to_string()))?;
                result.map_err(|error| hook_error(error.to_string()))
            };
            Box::pin(CancelOnDrop {
                future: Box::pin(future),
                cancelled,
            })
            .await
        })
    }

    fn on_response(
        &self,
        request: EngineRequest,
        response: EngineResponse,
    ) -> HookFuture<EngineResponse> {
        if self.response_hooks.is_empty() {
            return Box::pin(async move { Ok(response) });
        }

        let callbacks = Arc::clone(&self.response_hooks);
        let python_slots = Arc::clone(&self.python_slots);
        let python_loop = Arc::clone(&self.python_loop);
        Box::pin(async move {
            let permit = match python_slots.try_acquire_owned() {
                Ok(permit) => permit,
                Err(_) => {
                    tracing::warn!("Python response-hook concurrency limit reached");
                    return Ok(EngineResponse::service_unavailable());
                }
            };
            let cancelled = Arc::new(AtomicBool::new(false));
            let worker_cancelled = Arc::clone(&cancelled);
            let future = async move {
                let result = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    Python::attach(|py| -> PyResult<EngineResponse> {
                        let mut response = response;
                        let py_request = Py::new(
                            py,
                            PyRequest::from_engine(request.clone())?,
                        )?;
                        let py_response =
                            Py::new(py, PyResponseContext::from_engine(py, &response)?)?;
                        for callback in callbacks.iter() {
                            let value =
                                callback.as_ref().call1(py, (py_request.clone_ref(py), py_response.clone_ref(py)))?;
                            let value = resolve_awaitable(
                                py,
                                value,
                                &python_loop,
                                &worker_cancelled,
                            )?;
                            if !value.bind(py).is_none() {
                                return Err(pyo3::exceptions::PyTypeError::new_err(
                                    "on_response hooks must return None; mutate response.headers or response.status_code",
                                ));
                            }
                        }
                        py_response.borrow(py).apply_to_engine(py, &mut response)?;
                        Ok(response)
                    })
                })
                .await
                .map_err(|error| hook_error(error.to_string()))?;
                result.map_err(|error| hook_error(error.to_string()))
            };
            let response = Box::pin(CancelOnDrop {
                future: Box::pin(future),
                cancelled,
            })
            .await?;
            Ok(response)
        })
    }
}

fn resolve_awaitable(
    py: Python<'_>,
    value: Py<PyAny>,
    python_loop: &PythonEventLoop,
    cancelled: &AtomicBool,
) -> PyResult<Py<PyAny>> {
    let is_awaitable: bool = py
        .import("inspect")?
        .getattr("isawaitable")?
        .call1((value.bind(py),))?
        .extract()?;
    if is_awaitable {
        python_loop.run_coroutine(py, value, || cancelled.load(Ordering::Acquire))
    } else {
        Ok(value)
    }
}

fn hook_error(message: impl Into<String>) -> HookError {
    Box::new(io::Error::other(message.into()))
}
