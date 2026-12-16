use async_trait::async_trait;
use inkcre_extension_sdk as wire;
use serde_json::Value;
use sqlx::PgConnection;

use super::{
    Arc, CALL_TIMEOUT, Descriptor, Error, ExtensionHost, Manifest, Process, Publication, Result,
    Weak,
};
use crate::{
    Core, HydratedContent, Job, JobType, Storage, knowledge as k,
    source::{
        SOURCE_SEARCH_METHOD, Source, SourceCommand, SourceHandler, SourceSearchError,
        SourceSearchPage, SourceType,
    },
    worker::{JobContext, JobHandler},
};

#[derive(Clone)]
struct RuntimeLink {
    process: Weak<Process>,
    extension: String,
    version: String,
    peer_id: uuid::Uuid,
    knowledge_only: bool,
}

impl RuntimeLink {
    fn process(&self) -> crate::Result<Arc<Process>> {
        self.process
            .upgrade()
            .filter(|process| process.is_alive())
            .ok_or_else(|| crate::Error::Unsupported("Extension process is unavailable".into()))
    }

    async fn selected(&self, core: &Core) -> crate::Result<bool> {
        Ok(core
            .participation_get(&self.extension, self.peer_id)
            .await?
            .is_some_and(|selected| {
                selected.enabled != self.knowledge_only
                    && selected.distribution.as_deref() == Some(wire::DISTRIBUTION)
                    && selected.version == self.version
            }))
    }

    async fn eligible(&self, core: &Core) -> crate::Result<bool> {
        if !self
            .process
            .upgrade()
            .is_some_and(|process| process.is_idle())
        {
            return Ok(false);
        }
        self.selected(core).await
    }

    async fn available(&self, core: &Core) -> crate::Result<bool> {
        if !self
            .process
            .upgrade()
            .is_some_and(|process| process.is_alive())
        {
            return Ok(false);
        }
        self.selected(core).await
    }

    async fn short(&self, core: &Core, method: &str, params: Value) -> Result<Value> {
        if !self.selected(core).await? {
            return Err(Error::Conflict("Extension 精确选择已撤回".into()));
        }
        Self::call_short(self.process()?.as_ref(), method, params).await
    }

    async fn call_short(process: &Process, method: &str, params: Value) -> Result<Value> {
        if super::storage_host::is_borrowed_storage() {
            return process
                .try_call(method, params)
                .await?
                .ok_or_else(|| crate::Error::Conflict("Storage provider is busy".into()).into());
        }
        process.call(method, params, Some(CALL_TIMEOUT)).await
    }

    fn storage_bytes(&self) -> bool {
        self.process.upgrade().is_some_and(|process| {
            process
                .storage_wire
                .load(std::sync::atomic::Ordering::Acquire)
        })
    }

    async fn long(
        &self,
        context: &JobContext,
        method: &str,
        params: Value,
    ) -> crate::Result<Value> {
        if !self.selected(context.core()).await? {
            return Err(crate::Error::Unsupported(
                "Extension selection is unavailable".into(),
            ));
        }
        let process = self.process()?;
        let result = tokio::select! {
            biased;
            _ = context.cancelled() => Err(crate::Error::Conflict("Extension Job execution was cancelled".into())),
            _ = process.stopped() => {
                context.cancel();
                Err(crate::Error::Conflict("Extension execution capability was withdrawn".into()))
            },
            result = process.call(method, params, None) => result.map_err(core_error),
        };
        if !process.is_alive() {
            process.terminate().await;
        }
        result
    }
}

fn core_error(error: Error) -> crate::Error {
    match error {
        Error::Core(error) => error,
        Error::Remote(_) => {
            crate::Error::InvalidInput("Extension business operation failed".into())
        }
        _ => crate::Error::Unsupported("Extension runtime operation failed".into()),
    }
}

fn knowledge_error(error: Error) -> k::Error {
    match error {
        Error::Remote(code) if code == "unsupported_capability" => {
            k::Error::Unsupported("Extension projection".into())
        }
        error => k::Error::Core(core_error(error)),
    }
}

fn encode(value: impl serde::Serialize) -> Result<Value> {
    serde_json::to_value(value).map_err(Error::from)
}

struct ResolverAdapter {
    link: RuntimeLink,
    capability: wire::ResolverCapability,
    reader: Option<Arc<super::reader::Reader>>,
}

impl ResolverAdapter {
    async fn read(
        &self,
        context: &k::ResolverContext,
        mut operation: wire::ResolverOperation,
    ) -> k::Result<k::ReadValue> {
        if self.link.knowledge_only {
            match &mut operation {
                wire::ResolverOperation::Solve {
                    materialize_missing,
                    ..
                }
                | wire::ResolverOperation::Text {
                    materialize_missing,
                    ..
                } => {
                    *materialize_missing = false;
                }
                _ => {}
            }
        }
        let refresh = match operation {
            wire::ResolverOperation::Solve { refresh, .. }
            | wire::ResolverOperation::Text { refresh, .. }
            | wire::ResolverOperation::Label { refresh } => refresh,
            wire::ResolverOperation::Read { .. } => false,
        };
        let content = context.actual_content(refresh).await?;
        let relations =
            if self.capability.relations.include_in || self.capability.relations.include_out {
                context
                    .relations(
                        self.capability.relations.include_in,
                        self.capability.relations.include_out,
                        refresh,
                    )
                    .await?
                    .into_iter()
                    .map(|relation| wire::RelationSnapshot {
                        id: relation.id,
                        from_: relation.from_,
                        to_: relation.to_,
                        content: relation.content,
                    })
                    .collect()
            } else {
                Vec::new()
            };
        let block = wire::BlockSnapshot {
            id: context.block.id,
            storage: context.block.storage,
            resolver: context.block.resolver.clone(),
            content: context.block.content.clone(),
        };
        let resolver = self.capability.id.clone();
        let packed = self.link.process.upgrade().is_some_and(|process| {
            process
                .resolver_wire
                .load(std::sync::atomic::Ordering::Acquire)
        });
        let (method, params) = if packed {
            let content = match content {
                HydratedContent::Text(text) => wire::ResolverContent::Text(text),
                HydratedContent::Bytes(bytes) => {
                    if bytes.len() > wire::MAX_BINARY_CONTENT_BYTES {
                        return Err(k::Error::InvalidInput(
                            "Extension Resolver input exceeds byte limit",
                        ));
                    }
                    wire::ResolverContent::Bytes(wire::BinaryContent(bytes))
                }
            };
            (
                "resolver_read_value",
                encode(wire::ResolverValueRequest {
                    resolver,
                    input: wire::ResolverValueInput {
                        block,
                        content,
                        relations,
                    },
                    operation,
                }),
            )
        } else {
            let content = match content {
                HydratedContent::Text(text) => wire::Content::Text(text),
                HydratedContent::Bytes(bytes) => wire::Content::Bytes(bytes),
            };
            (
                "resolver_read",
                encode(wire::ResolverRequest {
                    resolver,
                    input: wire::ResolverInput {
                        block,
                        content,
                        relations,
                    },
                    operation,
                }),
            )
        };
        let core = context.knowledge.core();
        let params = params.map_err(knowledge_error)?;
        let result = if let Some(reader) = &self.reader {
            if !self.link.selected(core).await? {
                return Err(k::Error::Unsupported(
                    "Extension selection was withdrawn".into(),
                ));
            }
            let active = self.link.process()?;
            let process = reader.process(&active).await.map_err(knowledge_error)?;
            if !active.is_alive() || !self.link.selected(core).await? {
                return Err(k::Error::Unsupported(
                    "Extension selection was withdrawn".into(),
                ));
            }
            RuntimeLink::call_short(&process, method, params).await
        } else {
            self.link.short(core, method, params).await
        }
        .map_err(knowledge_error)?;
        if packed {
            serde_json::from_value::<wire::ResolverValue>(result)
                .map(Into::into)
                .map_err(|_| k::Error::InvalidInput("Extension Resolver value is invalid"))
        } else {
            Ok(k::ReadValue::Json(result))
        }
    }
}

#[async_trait]
impl k::Resolver for ResolverAdapter {
    fn descriptor(&self) -> k::ResolverDescriptor {
        k::ResolverDescriptor {
            id: self.capability.id.clone(),
            description: self.capability.description.clone(),
            read_methods: self
                .capability
                .read_methods
                .iter()
                .map(|method| k::ReadMethod {
                    name: method.name.clone(),
                    description: method.description.clone(),
                    input_schema: method.input_schema.clone(),
                })
                .collect(),
            draft: self
                .capability
                .draft
                .as_ref()
                .map(|draft| k::DraftCapability {
                    description: draft.description.clone(),
                    input_schema: draft.input_schema.clone(),
                }),
        }
    }

    fn lexical_parts(&self) -> Vec<k::LexicalPart> {
        if self.link.extension != "inkcre/mail" || self.capability.id != "extensions.mail.email.v1"
        {
            return Vec::new();
        }
        [
            "core.text.v1",
            "core.html.v1",
            "extensions.mail.newsletter_text.v1",
            "extensions.mail.newsletter_html.v1",
        ]
        .into_iter()
        .map(|resolver| k::LexicalPart {
            resolver: resolver.into(),
            relation: serde_json::json!({"role":"body"}),
        })
        .collect()
    }

    fn validate_content(&self, content: &HydratedContent) -> k::Result<()> {
        let invalid = || k::Error::InvalidContent {
            resolver: self.capability.id.clone(),
            reason: "content differs from the declared Extension contract",
        };
        let value = match self.capability.content.kind {
            wire::ContentKind::Bytes => match content {
                HydratedContent::Bytes(bytes) => {
                    if self.capability.content.schema.is_none() {
                        return Ok(());
                    }
                    serde_json::to_value(bytes).map_err(|_| invalid())?
                }
                _ => return Err(invalid()),
            },
            wire::ContentKind::Text => Value::String(match content {
                HydratedContent::Text(text) => text.clone(),
                HydratedContent::Bytes(bytes) => {
                    String::from_utf8(bytes.clone()).map_err(|_| invalid())?
                }
            }),
            wire::ContentKind::Json => match content {
                HydratedContent::Text(text) => serde_json::from_str(text).map_err(|_| invalid())?,
                HydratedContent::Bytes(bytes) => {
                    serde_json::from_slice(bytes).map_err(|_| invalid())?
                }
            },
        };
        if let Some(schema) = &self.capability.content.schema {
            crate::models::validate_json(schema, &value).map_err(|_| invalid())?;
        }
        Ok(())
    }

    async fn solve(
        &self,
        context: &k::ResolverContext,
        options: k::ReadOptions,
    ) -> k::Result<Value> {
        self.solve_value(context, options)
            .await
            .map(k::ReadValue::into_json)
    }

    async fn solve_value(
        &self,
        context: &k::ResolverContext,
        options: k::ReadOptions,
    ) -> k::Result<k::ReadValue> {
        self.read(
            context,
            wire::ResolverOperation::Solve {
                refresh: options.refresh,
                materialize_missing: options.materialize_missing,
            },
        )
        .await
    }

    async fn text(
        &self,
        context: &k::ResolverContext,
        options: k::TextOptions,
    ) -> k::Result<Option<String>> {
        let value = self
            .read(
                context,
                wire::ResolverOperation::Text {
                    refresh: options.refresh,
                    materialize_missing: options.materialize_missing,
                    context: match options.context {
                        k::TextProjectionContext::Default => wire::TextContext::Default,
                        k::TextProjectionContext::Lexical => wire::TextContext::Lexical,
                    },
                },
            )
            .await?;
        serde_json::from_value(value.into_json())
            .map_err(|_| k::Error::InvalidInput("Extension text result must be string or null"))
    }

    async fn label(&self, context: &k::ResolverContext, refresh: bool) -> k::Result<String> {
        let value = self
            .read(context, wire::ResolverOperation::Label { refresh })
            .await?;
        serde_json::from_value(value.into_json())
            .map_err(|_| k::Error::InvalidInput("Extension label result must be a string"))
    }

    async fn invoke(
        &self,
        context: &k::ResolverContext,
        method: &str,
        arguments: Value,
    ) -> k::Result<Value> {
        self.invoke_value(context, method, arguments)
            .await
            .map(k::ReadValue::into_json)
    }

    async fn invoke_value(
        &self,
        context: &k::ResolverContext,
        method: &str,
        arguments: Value,
    ) -> k::Result<k::ReadValue> {
        self.read(
            context,
            wire::ResolverOperation::Read {
                method: method.into(),
                args: arguments,
            },
        )
        .await
    }

    async fn draft(&self, core: &Core, input: Value) -> k::Result<k::GraphDraft> {
        let value = self
            .link
            .short(
                core,
                "resolver_draft",
                encode(wire::ResolverDraftRequest {
                    resolver: self.capability.id.clone(),
                    input,
                })
                .map_err(knowledge_error)?,
            )
            .await
            .map_err(knowledge_error)?;
        serde_json::from_value(value)
            .map_err(|_| k::Error::InvalidInput("Extension draft result must be a typed graph"))
    }
}

struct StorageAdapter {
    link: RuntimeLink,
    capability: wire::StorageCapability,
}

impl StorageAdapter {
    async fn write(
        &self,
        core: &Core,
        storage: &Storage,
        pointer: Option<&str>,
        data: &[u8],
    ) -> k::Result<Value> {
        let storage = storage_snapshot(storage);
        let pointer = pointer.map(str::to_owned);
        let (method, arguments) = if self.link.storage_bytes() {
            if data.len() > wire::MAX_STORAGE_CONTENT_BYTES {
                return Err(k::Error::InvalidInput(
                    "Extension Storage input exceeds byte limit",
                ));
            }
            let method = if pointer.is_some() {
                "storage_update_bytes"
            } else {
                "storage_create_bytes"
            };
            (
                method,
                encode(wire::StorageBytesWriteRequest {
                    storage,
                    pointer,
                    data: wire::StorageBytes(data.to_vec()),
                }),
            )
        } else {
            let method = if pointer.is_some() {
                "storage_update"
            } else {
                "storage_create"
            };
            (
                method,
                encode(wire::StorageWriteRequest {
                    storage,
                    pointer,
                    data: data.to_vec(),
                }),
            )
        };
        self.link
            .short(core, method, arguments.map_err(knowledge_error)?)
            .await
            .map_err(knowledge_error)
    }
}

fn storage_snapshot(storage: &Storage) -> wire::StorageSnapshot {
    wire::StorageSnapshot {
        id: storage.id,
        type_id: storage.type_.clone(),
        config: storage.config.clone(),
    }
}

#[async_trait]
impl k::StorageHandler for StorageAdapter {
    fn descriptor(&self) -> k::StorageDescriptor {
        k::StorageDescriptor {
            id: self.capability.id.clone(),
            description: self.capability.description.clone(),
            config_schema: self.capability.config_schema.clone(),
            writable: self.capability.writable,
        }
    }
    async fn read(&self, core: &Core, storage: &Storage, pointer: &str) -> k::Result<Vec<u8>> {
        let packed = self.link.storage_bytes();
        let value = self
            .link
            .short(
                core,
                if packed {
                    "storage_read_bytes"
                } else {
                    "storage_read"
                },
                encode(wire::StorageReadRequest {
                    storage: storage_snapshot(storage),
                    pointer: pointer.into(),
                })
                .map_err(knowledge_error)?,
            )
            .await
            .map_err(knowledge_error)?;
        if packed {
            serde_json::from_value::<wire::StorageBytes>(value).map(|bytes| bytes.0)
        } else {
            serde_json::from_value(value)
        }
        .map_err(|_| k::Error::InvalidInput("Extension Storage read must return bytes"))
    }
    fn writable(&self) -> Option<&dyn k::WritableStorageHandler> {
        (self.capability.writable && !self.link.knowledge_only).then_some(self)
    }
}

#[async_trait]
impl k::WritableStorageHandler for StorageAdapter {
    async fn create(
        &self,
        core: &Core,
        _connection: &mut PgConnection,
        storage: &Storage,
        data: &[u8],
    ) -> k::Result<String> {
        let value = self.write(core, storage, None, data).await?;
        serde_json::from_value(value)
            .map_err(|_| k::Error::InvalidInput("Extension Storage create must return its pointer"))
    }
    async fn update(
        &self,
        core: &Core,
        _connection: &mut PgConnection,
        storage: &Storage,
        pointer: &str,
        data: &[u8],
    ) -> k::Result<bool> {
        let value = self.write(core, storage, Some(pointer), data).await?;
        serde_json::from_value(value)
            .map_err(|_| k::Error::InvalidInput("Extension Storage update must return existence"))
    }
    async fn delete(
        &self,
        core: &Core,
        _connection: &mut PgConnection,
        storage: &Storage,
        pointer: &str,
    ) -> k::Result<bool> {
        let value = self
            .link
            .short(
                core,
                "storage_delete",
                encode(wire::StorageReadRequest {
                    storage: storage_snapshot(storage),
                    pointer: pointer.into(),
                })
                .map_err(knowledge_error)?,
            )
            .await
            .map_err(knowledge_error)?;
        serde_json::from_value(value)
            .map_err(|_| k::Error::InvalidInput("Extension Storage delete must return existence"))
    }
}

struct SourceAdapter {
    link: RuntimeLink,
    capability: wire::SourceCapability,
    supports_search: bool,
}

impl SourceAdapter {
    async fn execute(
        &self,
        context: JobContext,
        source: Source,
        config: Value,
        backfill: bool,
    ) -> crate::Result<()> {
        if source.type_ != self.capability.id {
            return Err(crate::Error::Unsupported(
                "Source type changed before execution".into(),
            ));
        }
        let request = wire::SourceRequest {
            source: source.id,
            type_id: source.type_,
            job: context.job_id(),
            config,
        };
        let value = self
            .link
            .long(
                &context,
                if backfill {
                    "source_backfill"
                } else {
                    "source_collect"
                },
                encode(request).map_err(core_error)?,
            )
            .await?;
        let outcome: wire::SourceOutcome = serde_json::from_value(value).map_err(|_| {
            crate::Error::InvalidInput("Extension Source outcome is invalid".into())
        })?;
        context.patch_state(outcome.state).await
    }
}

#[async_trait]
impl SourceHandler for SourceAdapter {
    async fn can_handle(
        &self,
        core: &Core,
        source: &Source,
        command: SourceCommand,
    ) -> crate::Result<bool> {
        if source.type_ != self.capability.id
            || (command == SourceCommand::Backfill
                && self.capability.backfill_config_schema.is_none())
        {
            return Ok(false);
        }
        self.link.available(core).await
    }
    async fn search_text(
        &self,
        source: &Source,
        query: &str,
        limit: usize,
        options: Value,
    ) -> std::result::Result<SourceSearchPage, SourceSearchError> {
        use SourceSearchError::{InvalidArguments, InvalidResult, Timeout, Unavailable};
        if !self.supports_search || source.type_ != self.capability.id {
            return Err(Unavailable);
        }
        let process = self.link.process().map_err(|_| Unavailable)?;
        if !self
            .link
            .selected(&process.core)
            .await
            .map_err(|_| Unavailable)?
        {
            return Err(Unavailable);
        }
        if !(1..=20).contains(&limit) || !(1..=512).contains(&query.chars().count()) {
            return Err(InvalidArguments);
        }
        let mut arguments = options.as_object().cloned().ok_or(InvalidArguments)?;
        arguments.insert("query".into(), serde_json::json!(query));
        arguments.insert("limit".into(), serde_json::json!(limit));
        let params = serde_json::json!({
            "method": SOURCE_SEARCH_METHOD,
            "params": {"source": source.id, "type_id": source.type_, "arguments": arguments}
        });
        let result = RuntimeLink::call_short(&process, "invoke", params)
            .await
            .map_err(|error| match error {
                Error::Remote(code) => match code.as_str() {
                    "invalid_arguments" => InvalidArguments,
                    "invalid_result" => InvalidResult,
                    "timeout" => Timeout,
                    _ => Unavailable,
                },
                Error::QueueTimeout => Timeout,
                _ => Unavailable,
            })?;
        serde_json::from_value(result).map_err(|_| InvalidResult)
    }
    async fn collect(
        &self,
        context: JobContext,
        source: Source,
        config: Value,
    ) -> crate::Result<()> {
        self.execute(context, source, config, false).await
    }
    async fn backfill(
        &self,
        context: JobContext,
        source: Source,
        config: Value,
    ) -> crate::Result<()> {
        self.execute(context, source, config, true).await
    }
}

struct JobAdapter {
    link: RuntimeLink,
    capability: wire::JobCapability,
}

fn job_request(job: &Job, peer_id: uuid::Uuid) -> wire::JobRequest {
    wire::JobRequest {
        job: job.id,
        type_id: job.type_.clone(),
        peer_id: peer_id.to_string(),
        parameters: job.parameters.clone(),
        state: job.state.clone(),
    }
}

#[async_trait]
impl JobHandler for JobAdapter {
    fn job_type(&self) -> JobType {
        JobType {
            id: self.capability.id.clone(),
            description: self.capability.description.clone(),
            parameters_schema: self.capability.parameters_schema.clone(),
            default_timeout_seconds: self.capability.default_timeout_seconds,
        }
    }
    async fn can_handle(&self, core: &Core, job: &Job) -> crate::Result<bool> {
        if job.type_ != self.capability.id || !self.link.eligible(core).await? {
            return Ok(false);
        }
        let process = self.link.process()?;
        let Some(result) = process
            .try_call(
                "job_can_handle",
                encode(job_request(job, self.link.peer_id)).map_err(core_error)?,
            )
            .await
            .map_err(core_error)?
        else {
            return Ok(false);
        };
        serde_json::from_value(result).map_err(|_| {
            crate::Error::InvalidInput("Extension Job eligibility must be boolean".into())
        })
    }
    async fn handle(&self, context: JobContext, job: Job) -> crate::Result<()> {
        let value = self
            .link
            .long(
                &context,
                "job_execute",
                encode(job_request(&job, self.link.peer_id)).map_err(core_error)?,
            )
            .await?;
        let outcome: wire::JobOutcome = serde_json::from_value(value)
            .map_err(|_| crate::Error::InvalidInput("Extension Job outcome is invalid".into()))?;
        context.patch_state(outcome.state).await
    }
}

pub(super) async fn publish(
    host: &ExtensionHost,
    manifest: &Manifest,
    descriptor: &Descriptor,
    process: &Arc<Process>,
    knowledge_only: bool,
    reader: Option<Arc<super::reader::Reader>>,
) -> Result<()> {
    descriptor.capabilities.validate()?;
    for capability in &descriptor.capabilities.resolvers {
        if let Some(schema) = &capability.content.schema {
            jsonschema::options()
                .with_draft(jsonschema::Draft::Draft202012)
                .build(schema)
                .map_err(|_| Error::Invalid("Resolver canonical content schema 无效".into()))?;
        }
    }
    if !knowledge_only && !descriptor.capabilities.jobs.is_empty() && host.jobs.is_none() {
        return Err(Error::Conflict("宿主未配置 Job registry".into()));
    }
    if !knowledge_only && !descriptor.capabilities.sources.is_empty() && host.sources.is_none() {
        return Err(Error::Conflict("宿主未配置 Source runtime".into()));
    }
    let owner = uuid::Uuid::new_v4();
    let registry = host.core.knowledge().registry().clone();
    *process
        .control
        .publication
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Publication {
        owner,
        knowledge: registry.clone(),
        jobs: host.jobs.clone(),
        sources: host
            .sources
            .as_ref()
            .map(|runtime| runtime.registry().clone()),
    });
    let link = RuntimeLink {
        process: Arc::downgrade(process),
        extension: manifest.name.clone(),
        version: manifest.version.to_string(),
        peer_id: host.peer_id,
        knowledge_only,
    };
    for capability in &descriptor.capabilities.resolvers {
        registry
            .register_resolver(
                owner,
                Arc::new(ResolverAdapter {
                    reader: reader.clone(),
                    link: link.clone(),
                    capability: capability.clone(),
                }),
            )
            .map_err(crate::Error::from)?;
    }
    for capability in &descriptor.capabilities.storages {
        let handler = Arc::new(StorageAdapter {
            link: link.clone(),
            capability: capability.clone(),
        });
        if knowledge_only {
            registry.register_passive_storage(owner, handler)
        } else {
            registry.register_storage(owner, handler)
        }
        .map_err(crate::Error::from)?;
    }
    if knowledge_only {
        return Ok(());
    }
    if let Some(sources) = &host.sources {
        for capability in &descriptor.capabilities.sources {
            let source_type = SourceType {
                id: capability.id.clone(),
                description: capability.description.clone(),
                config_schema: capability.config_schema.clone(),
                collect_config_schema: capability.collect_config_schema.clone(),
                backfill_config_schema: capability.backfill_config_schema.clone(),
            };
            sources.registry().register(
                owner,
                source_type,
                Arc::new(SourceAdapter {
                    link: link.clone(),
                    capability: capability.clone(),
                    supports_search: descriptor
                        .methods
                        .iter()
                        .any(|method| method == SOURCE_SEARCH_METHOD),
                }),
            )?;
        }
        sources.sync_catalog().await?;
    }
    if let Some(jobs) = &host.jobs {
        for capability in &descriptor.capabilities.jobs {
            jobs.register_owned(
                owner,
                Arc::new(JobAdapter {
                    link: link.clone(),
                    capability: capability.clone(),
                }),
            )?;
        }
        jobs.publish_catalog(&host.core).await?;
    }
    host.core
        .knowledge()
        .sync_storage_types()
        .await
        .map_err(crate::Error::from)?;
    Ok(())
}
