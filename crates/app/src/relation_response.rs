use chrono::{DateTime, Utc};
use inkcre_core::{Block, GraphModel, Relation};
use schemars::JsonSchema;
use serde::Serialize;

#[derive(JsonSchema, Serialize)]
pub(crate) struct CanonicalRelation {
    id: i32,
    from_block_id: Option<i32>,
    to_block_id: Option<i32>,
    content: String,
    updated_at: Option<DateTime<Utc>>,
}

impl From<Relation> for CanonicalRelation {
    fn from(relation: Relation) -> Self {
        let Relation {
            id,
            from_,
            to_,
            content,
            updated_at,
        } = relation;
        Self {
            id,
            from_block_id: from_,
            to_block_id: to_,
            content,
            updated_at,
        }
    }
}

#[derive(JsonSchema, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum RelationEntity {
    Relation(CanonicalRelation),
}

#[derive(JsonSchema, Serialize)]
pub(crate) struct CanonicalGraph {
    blocks: Vec<Block>,
    relations: Vec<CanonicalRelation>,
}

impl CanonicalGraph {
    pub(crate) fn new(blocks: Vec<Block>, relations: Vec<Relation>) -> Self {
        Self {
            blocks,
            relations: relations.into_iter().map(CanonicalRelation::from).collect(),
        }
    }
}

impl From<GraphModel> for CanonicalGraph {
    fn from(graph: GraphModel) -> Self {
        Self::new(graph.blocks, graph.relations)
    }
}
