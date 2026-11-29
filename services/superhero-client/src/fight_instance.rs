use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

use tokio::task::JoinHandle;

use log::info;
use spacetimedb_sdk::{DbContext, error::InternalError};

static NEXT_INSTANCE_NUMBER: AtomicU32 = AtomicU32::new(1);

use crate::generated::{
    DbConnection, FightResult, benchmark_noop, clear_fights, execute_random_fight,
};

pub struct SpacetimeConnectionInstance {
    pub(crate) instance_number: u32,
    pub(crate) connection: Arc<DbConnection>,
    runtime_task: Option<JoinHandle<()>>,
    disconnected: bool,
}

impl SpacetimeConnectionInstance {
    pub async fn new(db_name: &str, db_url: &str) -> Result<Self, spacetimedb_sdk::Error> {
        let instance_number = NEXT_INSTANCE_NUMBER.fetch_add(1, Ordering::Relaxed);
        let connection = Self::connect_to_client(db_name, db_url, instance_number)?;

        let connection = Arc::new(connection);
        let runtime_connection = Arc::clone(&connection);
        let instance_number_for_runtime = instance_number;
        let runtime_task = tokio::spawn(async move {
            if let Err(error) = runtime_connection.run_async().await {
                info!(
                    "Instance {} SpacetimeDB connection stopped: {:?}",
                    instance_number_for_runtime, error
                );
            }
        });
        let instance = Self {
            instance_number,
            connection,
            runtime_task: Some(runtime_task),
            disconnected: false,
        };
        info!("Instance {} created", instance_number);
        info!("Instance {} job started", instance_number);
        Ok(instance)
    }

    pub async fn noop(&self) -> anyhow::Result<u64> {
        let (result_sender, result_receiver) =
            tokio::sync::oneshot::channel::<Result<u64, InternalError>>();

        self.connection.procedures.benchmark_noop_then(|_ctx, e| {
            result_sender.send(e).unwrap();
        });
        Ok(result_receiver.into_future().await??)
    }

    pub async fn perform_fight(&self) -> anyhow::Result<FightResult> {
        let (result_sender, result_receiver) =
            tokio::sync::oneshot::channel::<Result<FightResult, InternalError>>();

        self.connection
            .procedures
            .execute_random_fight_then(|_ctx, e| {
                match result_sender.send(e) {
                    Ok(_) => {}
                    Err(_) => {
                        info!("Error confirming result, run aborted");
                    }
                }
                // }
            });
        Ok(result_receiver.into_future().await??)
    }

    pub async fn clear_fights(&self) -> anyhow::Result<u64> {
        let (result_sender, result_receiver) =
            tokio::sync::oneshot::channel::<Result<u64, InternalError>>();
        self.connection
            .procedures
            .clear_fights_then(move |_ctx, result| {
                result_sender.send(result).unwrap();
            });
        let cleared = result_receiver.await??;
        info!(
            "Instance {} cleared {} fights",
            self.instance_number, cleared
        );
        Ok(cleared)
    }

    pub async fn shutdown(mut self) {
        self.disconnected = true;
        let _ = self.connection.disconnect();
        if let Some(runtime_task) = self.runtime_task.take() {
            let _ = runtime_task.await;
        }
        info!("Instance {} disconnected", self.instance_number);
    }

    fn connect_to_client(
        db_name: &str,
        db_url: &str,
        instance_number: u32,
    ) -> Result<DbConnection, spacetimedb_sdk::Error> {
        info!(
            "Instance {} connecting to spacetimedb. URL: {} DB: {}",
            instance_number, db_url, db_name
        );
        DbConnection::builder()
            .with_uri(db_url)
            .with_database_name(db_name)
            .with_confirmed_reads(false)
            .build()
    }
}

impl Drop for SpacetimeConnectionInstance {
    fn drop(&mut self) {
        if self.disconnected {
            return;
        }
        if let Err(error) = self.connection.disconnect() {
            info!(
                "Instance {} connection already disconnected: {:?}",
                self.instance_number, error
            );
        } else {
            info!("Instance {} disconnected", self.instance_number);
        }
    }
}
