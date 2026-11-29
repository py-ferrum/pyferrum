use crate::request::Request;
use crate::response::Response;
use std::error::Error;
use std::future::Future;
use std::pin::Pin;

pub type HookError = Box<dyn Error + Send + Sync>;
pub type HookFuture<T> = Pin<Box<dyn Future<Output = Result<T, HookError>> + Send>>;

pub enum RequestHookOutcome {
    Continue(Option<crate::json::JsonValue>),
    Respond(Response, Option<crate::json::JsonValue>),
}

pub trait RequestHooks: Send + Sync {
    fn on_request(&self, request: Request) -> HookFuture<RequestHookOutcome>;

    fn on_response(&self, request: Request, response: Response) -> HookFuture<Response>;
}

pub struct NoopRequestHooks;

impl RequestHooks for NoopRequestHooks {
    fn on_request(&self, _request: Request) -> HookFuture<RequestHookOutcome> {
        Box::pin(async { Ok(RequestHookOutcome::Continue(None)) })
    }

    fn on_response(&self, _request: Request, response: Response) -> HookFuture<Response> {
        Box::pin(async move { Ok(response) })
    }
}
