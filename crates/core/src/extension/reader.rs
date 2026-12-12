use super::{CALL_TIMEOUT, Error, ExtensionHost, Result};
use std::sync::{Arc, atomic::Ordering};

// The reader never publishes capabilities. Its lifetime belongs to one active generation.
pub(super) struct Reader {
    loader: ExtensionHost,
    manifest: super::Manifest,
    descriptor: super::Descriptor,
    context: super::StartContext,
}

impl Reader {
    pub(super) fn new(
        host: &ExtensionHost,
        manifest: &super::Manifest,
        descriptor: &super::Descriptor,
        context: super::StartContext,
    ) -> Self {
        Self {
            loader: ExtensionHost {
                database_url: host.database_url.clone(),
                ..ExtensionHost::new(host.core.clone(), host.peer_id, host.manifest_dir.clone())
            },
            manifest: manifest.clone(),
            descriptor: descriptor.clone(),
            context,
        }
    }

    pub(super) async fn process(&self, active: &super::Process) -> Result<Arc<super::Process>> {
        let mut slot = active.reader.lock().await;
        if let Some(process) = slot.as_ref().filter(|process| process.is_alive()) {
            return Ok(process.clone());
        }
        let start = async {
            let running = self
                .loader
                .open_exact(
                    &self.manifest.name,
                    &self.manifest.version.to_string(),
                    None,
                    true,
                )
                .await?;
            if running.manifest != self.manifest
                || serde_json::to_value(&running.descriptor)?
                    != serde_json::to_value(&self.descriptor)?
            {
                return Err(Error::Conflict("读取进程与运行中的扩展不匹配".into()));
            }
            let response = running
                .process
                .call(
                    "start",
                    serde_json::to_value(&self.context)?,
                    Some(CALL_TIMEOUT),
                )
                .await?;
            if response["isolated_resolver_v1"] != true {
                return Err(Error::Conflict("扩展未确认独立 Resolver".into()));
            }
            running.process.resolver_materialization_wire.store(
                active.resolver_materialization_wire.load(Ordering::Acquire),
                Ordering::Release,
            );
            Ok(running.process)
        };
        let reader = tokio::select! {
            biased;
            _ = active.stopped() => return Err(Error::Conflict("扩展正在停止".into())),
            result = start => result?,
        };
        *slot = Some(reader.clone());
        Ok(reader)
    }
}
