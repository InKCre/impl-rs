use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    Entity, FeatureError, Item, LexicalEvidence, Reason, Status, invalid, non_null, rrf, twenty,
};
use crate::{Core, Error, Result, lexical, semantic};

#[derive(
    Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Feature {
    Lexical,
    Semantic,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FeatureQuery {
    pub query: String,
    #[schemars(length(min = 1, max = 2))]
    pub features: Vec<Feature>,
    #[serde(default = "twenty")]
    #[schemars(range(min = 1, max = 50))]
    pub limit: usize,
    #[serde(default, deserialize_with = "non_null")]
    #[schemars(with = "lexical::BlockFilters")]
    pub filters: Option<lexical::BlockFilters>,
    #[serde(default, deserialize_with = "non_null")]
    #[schemars(with = "i64", range(min = 1))]
    pub profile: Option<i64>,
}

impl FeatureQuery {
    pub fn validate(&self) -> Result<()> {
        if self.query.trim().is_empty()
            || !(1..=2).contains(&self.features.len())
            || (self.features.len() == 2 && self.features[0] == self.features[1])
            || !(1..=50).contains(&self.limit)
            || self.profile.is_some_and(|id| id <= 0)
            || self
                .filters
                .as_ref()
                .and_then(|f| f.resolver.as_ref())
                .is_some_and(|p| p.eq.trim().is_empty())
        {
            return Err(invalid("invalid feature query"));
        }
        Ok(())
    }
}

#[derive(Serialize)]
pub struct FeatureResult {
    pub status: Status,
    pub items: Vec<Item>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<FeatureError>,
    #[serde(skip)]
    pub empty_lexical: bool,
}

fn missing_projection(sqlstate: Option<&str>) -> bool {
    matches!(sqlstate, Some("42P01" | "42703"))
}

impl Core {
    pub async fn query_features(&self, mut request: FeatureQuery) -> Result<FeatureResult> {
        request.validate()?;
        request.query = request.query.trim().to_owned();
        let mut lists = Vec::new();
        let mut errors = Vec::new();
        let mut empty_lexical = false;
        for &feature in &request.features {
            let result = match feature {
                Feature::Lexical => self.lexical_feature(&request).await,
                Feature::Semantic => self.semantic_feature(&request).await,
            };
            match result {
                Ok(items) => {
                    empty_lexical |= feature == Feature::Lexical && items.is_empty();
                    self.record_event(
                        "inkcre.retrieval.candidates",
                        serde_json::json!({
                            "inkcre.retrieval.method": feature,
                            "inkcre.entity.block_ids": items.iter().filter_map(|item| match item.entity {
                                Entity::Block(id) => Some(id),
                                _ => None,
                            }).collect::<Vec<_>>(),
                            "inkcre.entity.relation_ids": items.iter().filter_map(|item| match item.entity {
                                Entity::Relation(id) => Some(id),
                                _ => None,
                            }).collect::<Vec<_>>(),
                            "inkcre.retrieval.candidate_count": items.len(),
                        }).as_object().expect("metadata object").clone(),
                    );
                    lists.push(items);
                }
                Err(error) => {
                    let (code, message) = match error {
                        Error::Unavailable("semantic retrieval default profile")
                        | Error::NotFound("embedding profile") => {
                            ("unavailable", "Feature retrieval unavailable")
                        }
                        Error::Database(ref error)
                            if error.as_database_error().is_some_and(|error| {
                                missing_projection(error.code().as_deref())
                            }) =>
                        {
                            ("unavailable", "Feature retrieval unavailable")
                        }
                        _ => ("failed", "Feature retrieval failed"),
                    };
                    errors.push(FeatureError {
                        feature,
                        code,
                        message: message.into(),
                    });
                }
            }
        }
        let items = rrf(
            lists.iter().map(|list| (list.as_slice(), 1.0)),
            60.0,
            request.limit,
        );
        let status = if lists.is_empty() {
            Status::Failed
        } else if items.is_empty() {
            Status::NotFound
        } else {
            Status::Found
        };
        Ok(FeatureResult {
            status,
            items,
            errors,
            empty_lexical,
        })
    }

    async fn lexical_feature(&self, request: &FeatureQuery) -> Result<Vec<Item>> {
        let rows = self
            .lexical_targets(lexical::LexicalRequest {
                query: request.query.clone(),
                limit: request.limit as i64,
                filters: request.filters.clone(),
            })
            .await?;
        Ok(rows
            .into_iter()
            .enumerate()
            .map(|(index, row)| Item {
                entity: Entity::Block(row.id),
                label: Some(row.label),
                score: 0.0,
                reasons: row
                    .evidence
                    .into_iter()
                    .map(|evidence| Reason::Feature {
                        feature: Feature::Lexical,
                        rank: index + 1,
                        score: Some(evidence.score),
                        profile: None,
                        excerpt: Some(evidence.excerpt),
                        evidence: Some(LexicalEvidence {
                            kind: evidence.kind,
                            entity: Entity::Block(evidence.id),
                        }),
                    })
                    .collect(),
            })
            .collect())
    }

    async fn semantic_feature(&self, request: &FeatureQuery) -> Result<Vec<Item>> {
        let rows = self
            .semantic_retrieve(semantic::Request {
                query: request.query.clone(),
                profile: request.profile,
                options: semantic::Options {
                    limit: request.limit as i64,
                    filters: request.filters.clone(),
                    ..Default::default()
                },
            })
            .await?;
        let mut items = Vec::with_capacity(rows.matches.len());
        for (index, row) in rows.matches.into_iter().enumerate() {
            let (entity, label) = if row.kind == "block" {
                let block: crate::Block = serde_json::from_value(row.entity)
                    .map_err(|_| Error::Unavailable("semantic result identity"))?;
                let entity = Entity::Block(block.id);
                (entity, self.retrieval_block_label(block).await)
            } else {
                let relation: crate::Relation = serde_json::from_value(row.entity)
                    .map_err(|_| Error::Unavailable("semantic result identity"))?;
                let content: String = relation.content.chars().take(160).collect();
                let entity = Entity::Relation(relation.id);
                let label = match (relation.from_, relation.to_) {
                    (Some(from), Some(to)) => format!("block:{from} → {content} → block:{to}"),
                    _ => entity.into(),
                };
                (entity, label)
            };
            items.push(Item {
                entity,
                label: Some(label),
                score: 0.0,
                reasons: vec![Reason::Feature {
                    feature: Feature::Semantic,
                    rank: index + 1,
                    score: Some(row.score),
                    profile: Some(rows.profile),
                    excerpt: None,
                    evidence: None,
                }],
            });
        }
        Ok(items)
    }
}

#[cfg(test)]
mod tests {
    use super::missing_projection;

    #[test]
    fn only_missing_projection_tables_or_columns_are_unavailable() {
        for code in ["42P01", "42703"] {
            assert!(missing_projection(Some(code)), "{code}");
        }
        for code in [Some("42501"), Some("57014"), None] {
            assert!(!missing_projection(code), "{code:?}");
        }
    }
}
