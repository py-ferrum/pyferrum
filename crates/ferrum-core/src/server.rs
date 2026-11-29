mod auth;
mod config;
mod dispatch;
mod hooks;
mod lifecycle;
mod metrics;

pub use auth::ApiKeyAuth;
pub use config::ServerConfig;
pub use hooks::{HookError, HookFuture, NoopRequestHooks, RequestHookOutcome, RequestHooks};
pub use lifecycle::Server;

use crate::router::Router;
use std::sync::Arc;
use tokio::sync::Semaphore;

#[derive(Clone)]
pub(super) struct ServerContext {
    router: Arc<Router>,
    config: Arc<ServerConfig>,
    rate_limiter: Arc<metrics::RateLimiter>,
    request_slots: Option<Arc<Semaphore>>,
    metrics: Arc<metrics::ServerMetrics>,
    hooks: Arc<dyn hooks::RequestHooks>,
}
