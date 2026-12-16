use std::sync::Arc;

use sqlx::PgPool;

use crate::config::Config;
use crate::ingest::ratelimit::RateLimiter;
use crate::sourcemaps::Cache;

#[derive(Clone)]
pub struct ThermiteState(Arc<Inner>);

pub struct Inner {
    pub db: PgPool,
    pub config: Config,
    pub rate_limiter: RateLimiter,
    // Trace traffic must never consume the error budget.
    pub(crate) trace_limiter: RateLimiter,
    pub(crate) source_maps: Cache,
}

impl ThermiteState {
    pub fn new(db: PgPool, config: Config) -> Self {
        let rate_limiter = RateLimiter::new(config.rate_limit_per_minute);
        Self(Arc::new(Inner {
            db,
            trace_limiter: RateLimiter::new(config.rate_limit_per_minute),
            config,
            rate_limiter,
            source_maps: Cache::default(),
        }))
    }
}

impl std::ops::Deref for ThermiteState {
    type Target = Inner;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
