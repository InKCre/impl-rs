use crate::{
    Block, Core, Error, Job, JobType, Result,
    knowledge::{TextOptions, TextProjectionContext},
    worker::{JobContext, JobHandler},
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use std::sync::Arc;
use unicode_casefold::UnicodeCaseFold;

pub const CAPABILITY: &str = "core.feature_retrieval.lexical.v1";
pub const MAINTAIN_JOB: &str = "core.feature_retrieval.lexical.maintain.v1";
pub const REBUILD_JOB: &str = "core.feature_retrieval.lexical.rebuild.v1";
#[derive(schemars::JsonSchema, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Equality<T> {
    pub eq: T,
}
fn predicate<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> std::result::Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}
#[derive(schemars::JsonSchema, Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlockFilters {
    #[serde(
        default,
        deserialize_with = "predicate",
        skip_serializing_if = "Option::is_none"
    )]
    pub resolver: Option<Equality<String>>,
    #[serde(
        default,
        deserialize_with = "predicate",
        skip_serializing_if = "Option::is_none"
    )]
    pub storage: Option<Equality<i32>>,
}
#[derive(schemars::JsonSchema, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LexicalRequest {
    pub query: String,
    #[serde(default = "crate::retrieval::default_page_size")]
    #[schemars(range(min = 1, max = crate::retrieval::MAX_PAGE_SIZE))]
    pub limit: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    pub filters: Option<BlockFilters>,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct LexicalMatch {
    pub block: Block,
    pub label: String,
    pub excerpt: String,
    pub evidence: String,
    pub rank: f64,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct LexicalResult {
    pub matches: Vec<LexicalMatch>,
    pub next_cursor: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MaintenanceOptions {
    pub max_records: usize,
    pub scan_page_size: usize,
    pub diagnostic_limit: usize,
}
impl Default for MaintenanceOptions {
    fn default() -> Self {
        Self {
            max_records: 100,
            scan_page_size: 100,
            diagnostic_limit: 20,
        }
    }
}
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct MaintenanceReport {
    pub indexed: usize,
    pub unavailable: usize,
    pub failed: usize,
    pub diagnostics: Vec<Diagnostic>,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Diagnostic {
    pub block: i32,
    pub outcome: String,
    pub reason: String,
}
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Parameters {
    #[serde(default)]
    options: JobOptions,
}
// Keep the resumable Job contract separate from public SDK struct literals.
#[derive(Default, Deserialize)]
#[serde(default)]
struct JobOptions {
    after_block: i32,
    rebuild_cutoff: Option<DateTime<Utc>>,
    #[serde(flatten)]
    limits: MaintenanceOptions,
}
#[derive(Serialize)]
struct JobReport {
    #[serde(flatten)]
    report: MaintenanceReport,
    deferred: usize,
    next_after_block: Option<i32>,
    rebuild_cutoff: Option<DateTime<Utc>>,
}
#[derive(FromRow)]
struct Candidate {
    #[sqlx(flatten)]
    block: Block,
    shallow: bool,
}

impl LexicalRequest {
    pub fn validate(&self) -> Result<()> {
        crate::retrieval::validate_query(&self.query, self.limit, self.filters.as_ref())
    }
}
impl Core {
    pub async fn lexical_retrieve(&self, request: LexicalRequest) -> Result<LexicalResult> {
        let page = self
            .ranked_retrieve(request.into(), crate::retrieval::Mode::Lexical)
            .await?;
        Ok(LexicalResult {
            next_cursor: page.cursor_after(page.hits.len()),
            matches: page
                .hits
                .into_iter()
                .filter_map(|hit| hit.lexical)
                .collect(),
        })
    }
    pub async fn lexical_maintain(
        &self,
        options: MaintenanceOptions,
        rebuild: bool,
    ) -> Result<MaintenanceReport> {
        let page = JobOptions {
            limits: options,
            ..Default::default()
        };
        Ok(self.lexical_page(page, rebuild).await?.report)
    }
    async fn lexical_page(&self, page: JobOptions, rebuild: bool) -> Result<JobReport> {
        let options = page.limits;
        if options.max_records == 0 || options.scan_page_size == 0 {
            return Err(Error::InvalidInput(
                "maintenance budgets must be positive".into(),
            ));
        }
        let cutoff = match (rebuild, page.rebuild_cutoff) {
            (false, _) => None,
            (true, Some(cutoff)) => Some(cutoff),
            (true, None) => Some(
                sqlx::query_scalar("SELECT CURRENT_TIMESTAMP")
                    .fetch_one(self.pool())
                    .await?,
            ),
        };
        let mut report = MaintenanceReport::default();
        let mut deferred = 0;
        let mut cursor = page.after_block;
        let mut processed = 0;
        let mut pending = Vec::new();
        while processed < options.max_records {
            let size = options
                .scan_page_size
                .min(options.max_records - processed)
                .min(i64::MAX as usize) as i64;
            let blocks: Vec<Candidate> = sqlx::query_as(include_str!("candidates.sql"))
                .bind(cursor)
                .bind(cutoff)
                .bind(size)
                .fetch_all(self.pool())
                .await?;
            let exhausted = blocks.len() < (size as usize);
            let mut projections = Vec::new();
            for Candidate { block, shallow } in blocks {
                cursor = block.id;
                processed += 1;
                let id = block.id;
                let version = block.updated_at;
                if shallow {
                    if matches!(block.resolver.as_str(), "core.audio.v1" | "core.video.v1")
                        && !crate::knowledge::MediaTools::is_configured(self)
                    {
                        record(&mut report, &options, id, true, "media_tools_unavailable");
                        continue;
                    }
                    pending.push((id, version));
                    continue;
                }
                let media = matches!(
                    block.resolver.as_str(),
                    "core.image.v1" | "core.audio.v1" | "core.video.v1"
                );
                let projected = async {
                    let reader = self.knowledge().from_block(block);
                    let label = reader.get_label(false).await?;
                    let text = reader
                        .get_text(TextOptions {
                            refresh: false,
                            materialize_missing: !media,
                            context: TextProjectionContext::Lexical,
                        })
                        .await?;
                    Ok::<_, crate::knowledge::Error>((label, text))
                }
                .await;
                match projected {
                    Ok((label, text)) if !label.trim().is_empty() => projections.push((
                        id,
                        version,
                        media,
                        label.trim().to_owned(),
                        text.and_then(|v| {
                            let v = v.trim().to_owned();
                            (!v.is_empty()).then_some(v)
                        }),
                    )),
                    Ok(_) => record(&mut report, &options, id, true, "empty_label"),
                    Err(crate::knowledge::Error::UnknownResolver(_)) => {
                        record(&mut report, &options, id, true, "unknown_resolver")
                    }
                    Err(crate::knowledge::Error::Unsupported(_)) => {
                        record(&mut report, &options, id, true, "unsupported_lexical_text")
                    }
                    Err(_) => record(&mut report, &options, id, false, "projection_failed"),
                }
            }
            if !projections.is_empty() {
                let write = async {
                    let mut tx = self.pool().begin().await?;
                    let mut indexed = 0;
                    for (id, version, media, label, text) in &projections {
                        indexed += sqlx::query(include_str!("upsert.sql"))
                            .bind(id)
                            .bind(label)
                            .bind(text)
                            .bind(version)
                            .bind(media)
                            .bind(cutoff)
                            .execute(&mut *tx)
                            .await?
                            .rows_affected() as usize;
                    }
                    tx.commit().await?;
                    Ok::<_, sqlx::Error>(indexed)
                }
                .await;
                match write {
                    Ok(count) => {
                        report.indexed += count;
                        deferred += projections.len() - count;
                        pending.extend(
                            projections
                                .into_iter()
                                .filter_map(|(id, version, media, ..)| {
                                    media.then_some((id, version))
                                }),
                        );
                    }
                    Err(_) => {
                        for (id, ..) in projections {
                            record(&mut report, &options, id, false, "projection_write_failed");
                        }
                    }
                }
            }
            if exhausted || processed == options.max_records {
                let had_pending = !pending.is_empty();
                // No model call can delay the commit of another page in this batch.
                for (id, version) in pending.drain(..) {
                    let Some(block) = self
                        .block_get(id)
                        .await?
                        .filter(|b| b.updated_at == version)
                    else {
                        continue;
                    };
                    // A different Peer may own the only reader for this storage.
                    let reader = self.knowledge().from_block(block);
                    if reader.actual_content(false).await.is_err() {
                        record(&mut report, &options, id, true, "media_source_unavailable");
                        continue;
                    }
                    let claimed = sqlx::query(include_str!("claim.sql"))
                        .bind(id)
                        .bind(version)
                        .execute(self.pool())
                        .await?
                        .rows_affected();
                    if claimed != 0
                        && reader
                            .get_text(TextOptions {
                                refresh: false,
                                materialize_missing: true,
                                context: TextProjectionContext::Lexical,
                            })
                            .await
                            .is_err()
                    {
                        record(&mut report, &options, id, false, "materialization_failed");
                    }
                }
                if exhausted && (!had_pending || rebuild) {
                    break;
                }
            }
        }
        // Materialization may have created children after the last candidate scan.
        let next_after_block = if processed == options.max_records {
            sqlx::query(include_str!("candidates.sql"))
                .bind(cursor)
                .bind(cutoff)
                .bind(1_i64)
                .fetch_optional(self.pool())
                .await?
                .map(|_| cursor)
        } else {
            None
        };
        Ok(JobReport {
            report,
            deferred,
            next_after_block,
            rebuild_cutoff: cutoff,
        })
    }
}
fn record(
    report: &mut MaintenanceReport,
    options: &MaintenanceOptions,
    block: i32,
    unavailable: bool,
    reason: &str,
) {
    let outcome = if unavailable {
        report.unavailable += 1;
        "unavailable"
    } else {
        report.failed += 1;
        "failed"
    };
    if report.diagnostics.len() < options.diagnostic_limit {
        report.diagnostics.push(Diagnostic {
            block,
            outcome: outcome.into(),
            reason: reason.into(),
        });
    }
}
pub(crate) fn excerpt(source: &str, query: &str) -> String {
    let chars: Vec<char> = source.chars().collect();
    let folded: Vec<char> = source.case_fold().collect();
    let needle: Vec<char> = query.case_fold().collect();
    let locate = |needle: &[char]| {
        if needle.is_empty() {
            None
        } else {
            folded.windows(needle.len()).position(|part| part == needle)
        }
    };
    let position = locate(&needle)
        .or_else(|| {
            query
                .split_whitespace()
                .filter_map(|term| locate(&term.case_fold().collect::<Vec<_>>()))
                .min()
        })
        .unwrap_or(0);
    let start = position.saturating_sub(280 / 3).min(chars.len());
    let end = (start + 280).min(chars.len());
    format!(
        "{}{}{}",
        if start > 0 { "…" } else { "" },
        chars[start..end].iter().collect::<String>(),
        if end < chars.len() { "…" } else { "" }
    )
}
struct MaintenanceHandler {
    rebuild: bool,
}
impl MaintenanceHandler {
    fn options(&self, job: &Job) -> Result<JobOptions> {
        let params: Parameters = serde_json::from_value(job.parameters.clone())
            .map_err(|_| Error::InvalidInput("invalid lexical maintenance parameters".into()))?;
        let options = params.options;
        if self.rebuild && options.after_block != 0 && options.rebuild_cutoff.is_none() {
            return Err(Error::InvalidInput(
                "a rebuild continuation requires its original cutoff".into(),
            ));
        }
        Ok(options)
    }
}
pub fn job_handlers() -> Vec<Arc<dyn JobHandler>> {
    vec![
        Arc::new(MaintenanceHandler { rebuild: false }),
        Arc::new(MaintenanceHandler { rebuild: true }),
    ]
}
#[async_trait]
impl JobHandler for MaintenanceHandler {
    fn job_type(&self) -> JobType {
        JobType {
            id: if self.rebuild {
                REBUILD_JOB
            } else {
                MAINTAIN_JOB
            }
            .into(),
            description: if self.rebuild {
                "Rebuild Block lexical records present before invocation."
            } else {
                "Maintain missing or stale Block lexical projection records."
            }
            .into(),
            default_timeout_seconds: if self.rebuild { 1800 } else { 900 },
            parameters_schema: serde_json::from_str(include_str!("parameters.json"))
                .expect("static lexical contract schema"),
        }
    }
    async fn can_handle(&self, core: &Core, job: &Job) -> Result<bool> {
        Ok(self.options(job).is_ok() && !core.knowledge().registry().resolvers()?.is_empty())
    }
    async fn handle(&self, context: JobContext, job: Job) -> Result<()> {
        let report = context
            .core()
            .lexical_page(self.options(&job)?, self.rebuild)
            .await?;
        context
            .set_state(
                serde_json::to_value(report)
                    .map_err(|_| Error::InvalidInput("invalid maintenance report".into()))?,
            )
            .await
    }
}
