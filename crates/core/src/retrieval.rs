mod position;

use crate::{Core, Error, Result, lexical, semantic};
pub use position::CursorScope;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const MAX_PAGE_SIZE: i64 = 100;

pub const fn default_page_size() -> i64 {
    20
}

/// The Agent and MCP expose the same per-call search budget.
pub fn page_size_schema() -> Value {
    json!({"type":"integer","minimum":1,"maximum":MAX_PAGE_SIZE,"default":default_page_size()})
}

pub(crate) fn validate_query(
    query: &str,
    limit: i64,
    filters: Option<&lexical::BlockFilters>,
) -> Result<()> {
    if query.trim().is_empty() || !(1..=MAX_PAGE_SIZE).contains(&limit) {
        return Err(Error::InvalidInput(format!(
            "nonempty query and limit 1..={MAX_PAGE_SIZE} required"
        )));
    }
    if filters
        .and_then(|f| f.resolver.as_ref())
        .is_some_and(|p| p.eq.trim().is_empty())
    {
        return Err(Error::InvalidInput("resolver.eq must be nonempty".into()));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Lexical,
    Semantic,
    #[default]
    Hybrid,
}

impl Mode {
    pub fn includes_lexical(self) -> bool {
        matches!(self, Self::Lexical | Self::Hybrid)
    }

    pub fn includes_semantic(self) -> bool {
        matches!(self, Self::Semantic | Self::Hybrid)
    }
}

#[derive(schemars::JsonSchema, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub query: String,
    pub profile: Option<i64>,
    #[serde(default)]
    pub options: semantic::Options,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}
impl Request {
    pub fn validate(&self) -> Result<()> {
        validate_query(
            &self.query,
            self.options.limit,
            self.options.filters.as_ref(),
        )?;
        if self
            .options
            .min_score
            .is_some_and(|v| !v.is_finite() || !(-1.0..=1.0).contains(&v))
            || self.options.entity_types.is_empty()
            || self
                .options
                .entity_types
                .iter()
                .any(|t| t != "block" && t != "relation")
        {
            return Err(Error::InvalidInput("invalid retrieval options".into()));
        }
        Ok(())
    }
}

pub struct Branches {
    pub lexical: Option<Result<lexical::LexicalResult>>,
    pub semantic: Option<Result<semantic::Retrieval>>,
}

impl Core {
    pub async fn retrieve(&self, query: &str, mode: Mode, limit: i64) -> Branches {
        self.retrieve_page(query, mode, limit, None).await
    }

    pub async fn retrieve_page(
        &self,
        query: &str,
        mode: Mode,
        limit: i64,
        cursor: Option<&str>,
    ) -> Branches {
        let (lexical, semantic) = tokio::join!(
            async {
                if mode.includes_lexical() {
                    Some(
                        self.lexical_retrieve(lexical::LexicalRequest {
                            query: query.into(),
                            cursor: cursor.map(str::to_owned),
                            limit,
                            filters: None,
                        })
                        .await,
                    )
                } else {
                    None
                }
            },
            async {
                if mode.includes_semantic() {
                    Some(
                        self.semantic_retrieve(semantic::Request {
                            query: query.into(),
                            cursor: cursor.map(str::to_owned),
                            profile: None,
                            options: semantic::Options {
                                limit,
                                ..Default::default()
                            },
                        })
                        .await,
                    )
                } else {
                    None
                }
            },
        );
        Branches { lexical, semantic }
    }
}

impl From<lexical::LexicalRequest> for Request {
    fn from(value: lexical::LexicalRequest) -> Self {
        Self {
            query: value.query,
            cursor: value.cursor,
            profile: None,
            options: semantic::Options {
                limit: value.limit,
                filters: value.filters,
                ..Default::default()
            },
        }
    }
}

pub struct RankedHit {
    pub indexed_label: Option<String>,
    pub lexical: Option<lexical::LexicalMatch>,
    pub semantic: Option<semantic::Match>,
}

pub struct RankedPage {
    pub hits: Vec<RankedHit>,
    scope: CursorScope,
    offset: i64,
    has_more: bool,
    /// None when semantic ranking was not requested or not available.
    pub profile: Option<i64>,
}

impl RankedPage {
    /// A transport may need a shorter prefix than the requested page.
    pub fn cursor_after(&self, count: usize) -> Option<String> {
        let partial = count < self.hits.len();
        (count > 0 && (partial || (count == self.hits.len() && self.has_more)))
            .then(|| self.scope.encode(self.offset + count as i64))
    }
}

#[derive(sqlx::FromRow)]
struct Row {
    kind: String,
    entity: Value,
    class: Option<i32>,
    lexical_score: Option<f64>,
    label: Option<String>,
    text: Option<String>,
    score: Option<f64>,
}

impl Row {
    fn hit(mut self, query: &str) -> Result<RankedHit> {
        let lexical = if let (Some(class), Some(rank)) = (self.class, self.lexical_score) {
            let label = self
                .label
                .take()
                .ok_or(Error::Unavailable("lexical projection"))?;
            let evidence = match class {
                4 => "label_exact",
                3 => "label_substring",
                2 => "text_substring",
                _ => "terms",
            };
            Some(lexical::LexicalMatch {
                block: serde_json::from_value(if self.score.is_some() {
                    self.entity.clone()
                } else {
                    self.entity.take()
                })
                .map_err(|_| Error::Unavailable("lexical Block"))?,
                excerpt: lexical::excerpt(self.text.as_deref().unwrap_or(&label), query),
                label,
                evidence: evidence.into(),
                rank,
            })
        } else {
            None
        };
        if self.score.is_some_and(|score| !score.is_finite()) {
            return Err(Error::InvalidInput("nonfinite cosine score".into()));
        }
        let semantic = self.score.map(|score| semantic::Match {
            kind: self.kind,
            entity: self.entity,
            score: score.clamp(-1.0, 1.0),
        });
        if lexical.is_none() && semantic.is_none() {
            return Err(Error::Unavailable("ranking evidence"));
        }
        Ok(RankedHit {
            indexed_label: self.label,
            lexical,
            semantic,
        })
    }
}

impl Core {
    /// REST projects a single branch. The MCP union merges evidence across
    /// both complete rankings before it materializes one page of entities.
    pub async fn ranked_retrieve(&self, request: Request, mode: Mode) -> Result<RankedPage> {
        request.validate()?;
        let query = request.query.trim();
        let options = &request.options;
        let scope = CursorScope::new(json!([
            "ranked.v1",
            mode,
            query,
            options.filters,
            request.profile,
            options.min_score,
            options.entity_types
        ]));
        let offset = scope.decode(request.cursor.as_deref())?.unwrap_or(0);
        let resolver = options
            .filters
            .as_ref()
            .and_then(|f| f.resolver.as_ref())
            .map(|p| p.eq.as_str());
        let storage = options
            .filters
            .as_ref()
            .and_then(|f| f.storage.as_ref())
            .map(|p| p.eq);
        let pattern = mode.includes_lexical().then(|| {
            format!(
                "%{}%",
                query
                    .replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_")
            )
        });
        let embedding = match mode {
            Mode::Lexical => None,
            Mode::Semantic => Some(self.retrieval_vector(&request).await?),
            Mode::Hybrid => self.retrieval_vector(&request).await.ok(),
        };
        let profile = embedding.as_ref().map(|(p, _)| p);
        let mut rows: Vec<Row> = sqlx::query_as(include_str!("retrieval/ranking.sql"))
            .bind(query)
            .bind(pattern)
            .bind(resolver)
            .bind(storage)
            .bind(embedding.as_ref().map(|(_, v)| v))
            .bind(profile.map(|p| p.id))
            .bind(profile.map(|p| p.updated_at))
            .bind(profile.map(|p| p.dimensions))
            .bind(options.min_score)
            .bind(profile.is_some() && options.entity_types.contains("block"))
            .bind(profile.is_some() && options.entity_types.contains("relation"))
            .bind(options.limit + 1)
            .bind(offset)
            .fetch_all(self.pool())
            .await?;
        let has_more = rows.len() as i64 > options.limit;
        rows.truncate(options.limit as usize);
        let hits = rows
            .into_iter()
            .map(|row| row.hit(query))
            .collect::<Result<_>>()?;
        Ok(RankedPage {
            hits,
            scope,
            offset,
            has_more,
            profile: profile.map(|p| p.id),
        })
    }
}
