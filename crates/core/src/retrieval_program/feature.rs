use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Entity, FeatureError, Item, LexicalEvidence, Reason, Status, invalid, rrf, twenty};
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
    pub filters: Option<lexical::BlockFilters>,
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

impl Core {
    pub async fn query_features(&self, request: FeatureQuery) -> Result<FeatureResult> {
        request.validate()?;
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
                Err(error) => errors.push(FeatureError {
                    feature,
                    code: match error {
                        Error::Unavailable(_) | Error::NotFound(_) => "unavailable",
                        _ => "failed",
                    },
                    message: error.to_string(),
                }),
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
            .lexical_ranked(lexical::LexicalRequest {
                query: request.query.clone(),
                limit: request.limit as i64,
                filters: request.filters.clone(),
            })
            .await?;
        Ok(rows
            .matches
            .into_iter()
            .enumerate()
            .map(|(index, row)| Item {
                entity: Entity::Block(row.block.id),
                label: Some(row.label),
                score: row.rank,
                reasons: vec![Reason::Feature {
                    feature: Feature::Lexical,
                    rank: index + 1,
                    score: Some(row.rank),
                    profile: None,
                    excerpt: Some(row.excerpt),
                    evidence: Some(LexicalEvidence {
                        kind: row.evidence,
                        entity: Entity::Block(row.block.id),
                    }),
                }],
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
        rows.matches
            .into_iter()
            .enumerate()
            .map(|(index, row)| {
                let id = serde_json::from_value::<i32>(row.entity["id"].clone())
                    .map_err(|_| Error::Unavailable("semantic result identity"))?;
                let entity = if row.kind == "block" {
                    Entity::Block(id)
                } else {
                    Entity::Relation(id)
                };
                Ok(Item {
                    entity,
                    label: None,
                    score: row.score,
                    reasons: vec![Reason::Feature {
                        feature: Feature::Semantic,
                        rank: index + 1,
                        score: Some(row.score),
                        profile: Some(rows.profile),
                        excerpt: None,
                        evidence: None,
                    }],
                })
            })
            .collect()
    }
}
