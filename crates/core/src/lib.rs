mod admission;
mod error;
mod extension_store;
mod graph;
mod jobs;
pub mod knowledge;
pub mod models;
pub mod peer;
mod storage;

pub mod agent;
pub mod ai;
pub mod cron;
pub mod deployment_config;
pub mod discovery;
pub mod extension;
pub mod graph_components;
pub mod lexical;
pub mod observability;
pub mod organization;
pub mod retrieval;
pub mod retrieval_program;
pub mod semantic;
pub mod sink;
pub mod source;
pub mod worker;

pub use admission::CONTRACT_REVISION;
pub use error::{Error, Result};
pub use graph::{EntityRecords, GraphBlockMapping, GraphInput, GraphSubmission, GraphTransaction};
pub use models::*;
pub use sqlx::PgPool;

use sqlx::postgres::PgPoolOptions;
use std::{sync::Arc, time::Duration};

#[derive(Clone)]
pub struct Core {
    pool: PgPool,
    pub(crate) knowledge_registry: Arc<knowledge::Registry>,
    pub(crate) media_tools: Arc<std::sync::OnceLock<knowledge::MediaTools>>,
    pub(crate) observation: Arc<std::sync::RwLock<Option<std::sync::Weak<observability::Runtime>>>>,
}

impl Core {
    pub async fn connect(database_url: &str, max_connections: u32) -> Result<Self> {
        if max_connections == 0 || max_connections > 100 {
            return Err(Error::InvalidInput(
                "max_connections must be 1..=100".into(),
            ));
        }
        let pool = PgPoolOptions::new()
            .max_connections(max_connections)
            .acquire_timeout(Duration::from_secs(15))
            .connect(database_url)
            .await?;
        let core = Self::from_pool(pool);
        core.admission().await?;
        Ok(core)
    }

    pub fn from_pool(pool: PgPool) -> Self {
        Self {
            pool,
            knowledge_registry: Arc::new(knowledge::Registry::default()),
            media_tools: Arc::default(),
            observation: Arc::new(std::sync::RwLock::new(None)),
        }
    }

    pub fn knowledge(&self) -> knowledge::Knowledge {
        knowledge::Knowledge::new(self.clone())
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub async fn close(&self) {
        self.pool.close().await;
    }
}
