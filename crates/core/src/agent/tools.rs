use super::{Runtime, Tool, ToolFailure};
use crate::{
    Core, Error,
    ai::FunctionTool,
    retrieval_program::{FeatureQuery, Request},
};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub fn register_builtin_tools(runtime: &mut Runtime, core: Core) -> crate::Result<()> {
    runtime.register(Arc::new(ReadTool { core: core.clone() }))?;
    runtime.register(Arc::new(RetrievalTool {
        core: core.clone(),
        program: false,
    }))?;
    runtime.register(Arc::new(RetrievalTool {
        core: core.clone(),
        program: true,
    }))?;
    runtime.register(Arc::new(super::resolver_tool::ResolverTool(core.clone())))?;
    runtime.register(Arc::new(super::graph_tools::GraphTool {
        core: core.clone(),
        path: true,
    }))?;
    runtime.register(Arc::new(super::graph_tools::GraphTool {
        core: core.clone(),
        path: false,
    }))?;
    runtime.register(Arc::new(super::component_tool::ComponentTool(core)))
}
struct ReadTool {
    core: Core,
}
fn failed(_: impl std::fmt::Display) -> ToolFailure {
    ToolFailure::Failed
}
fn invalid() -> ToolFailure {
    ToolFailure::Actionable(json!({"error":"invalid_arguments"}))
}
struct RetrievalTool {
    core: Core,
    program: bool,
}

#[async_trait]
impl Tool for RetrievalTool {
    fn definition(&self) -> FunctionTool {
        let (id, description, schema) = if self.program {
            (
                "run_retrieval_program",
                "Run a read-only v1 retrieval program with explicit steps. Return ranked entities and their reasons.",
                schemars::schema_for!(Request),
            )
        } else {
            (
                "retrieve",
                "Find ranked entities by lexical and/or semantic features. Return scores, reasons and per-feature errors.",
                schemars::schema_for!(FeatureQuery),
            )
        };
        FunctionTool {
            id: id.into(),
            description: description.into(),
            input_schema: schema.as_object().expect("tool schema object").clone(),
        }
    }

    async fn invoke(&self, input: Value) -> std::result::Result<Value, ToolFailure> {
        fn execution_error(error: Error) -> ToolFailure {
            if matches!(error, Error::InvalidInput(_)) {
                invalid()
            } else {
                failed(error)
            }
        }
        if self.program {
            let request: Request = serde_json::from_value(input).map_err(|_| invalid())?;
            let result = self
                .core
                .run_retrieval_program(request.program)
                .await
                .map_err(execution_error)?;
            serde_json::to_value(result).map_err(failed)
        } else {
            let query: FeatureQuery = serde_json::from_value(input).map_err(|_| invalid())?;
            let result = self
                .core
                .query_features(query)
                .await
                .map_err(execution_error)?;
            serde_json::to_value(result).map_err(failed)
        }
    }
}

fn one() -> i64 {
    1
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reference {
    #[serde(rename = "type")]
    kind: String,
    id: i32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    #[serde(default)]
    entities: Vec<Reference>,
    #[serde(default = "one")]
    random_count: i64,
}
#[async_trait]
impl Tool for ReadTool {
    fn definition(&self) -> FunctionTool {
        let schema = json!({"type":"object","additionalProperties":false,"properties":{"entities":{"type":"array","maxItems":20,"default":[],"items":{"type":"object","additionalProperties":false,"required":["type","id"],"properties":{"type":{"enum":["block","relation"]},"id":{"type":"integer"}}}},"random_count":{"type":"integer","minimum":1,"maximum":20,"default":1}}});
        FunctionTool {
            id: "get_entities".into(),
            description: "Read persisted Blocks or Relations without resolving content. Null may indicate an incorrect entity type.".into(),
            input_schema: schema.as_object().expect("tool schema object").clone(),
        }
    }
    async fn invoke(&self, input: Value) -> std::result::Result<Value, ToolFailure> {
        let input: Selection = serde_json::from_value(input).map_err(|_| invalid())?;
        if input.entities.len() > 20
            || !(1..=20).contains(&input.random_count)
            || (!input.entities.is_empty() && input.random_count != 1)
        {
            return Err(invalid());
        }
        if input.entities.is_empty() {
            let rows:Vec<crate::Block>=sqlx::query_as("SELECT id,storage,resolver,content,created_at,updated_at FROM inkcre.blocks ORDER BY random() LIMIT $1").bind(input.random_count).fetch_all(self.core.pool()).await.map_err(failed)?;
            self.core.record_event(
                "inkcre.entity.read",
                json!({
                    "inkcre.entity.read.kind": "persisted",
                    "inkcre.entity.block_ids": rows.iter().map(|b|b.id).collect::<Vec<_>>(),
                    "inkcre.entity.relation_ids": [],
                    "inkcre.entity.read.count": rows.len(),
                })
                .as_object()
                .expect("metadata object")
                .clone(),
            );
            return serde_json::to_value(rows).map_err(failed);
        }
        if input
            .entities
            .iter()
            .any(|r| r.kind != "block" && r.kind != "relation")
        {
            return Err(invalid());
        }
        let blocks = input
            .entities
            .iter()
            .filter(|r| r.kind == "block")
            .map(|r| r.id)
            .collect::<Vec<_>>();
        let relations = input
            .entities
            .iter()
            .filter(|r| r.kind == "relation")
            .map(|r| r.id)
            .collect::<Vec<_>>();
        let records = self
            .core
            .entity_records(&blocks, &relations)
            .await
            .map_err(failed)?;
        let block_ids = input
            .entities
            .iter()
            .filter(|r| r.kind == "block" && records.blocks.contains_key(&r.id))
            .map(|r| r.id)
            .collect::<Vec<_>>();
        let relation_ids = input
            .entities
            .iter()
            .filter(|r| r.kind == "relation" && records.relations.contains_key(&r.id))
            .map(|r| r.id)
            .collect::<Vec<_>>();
        self.core.record_event(
            "inkcre.entity.read",
            json!({
                "inkcre.entity.read.kind": "persisted",
                "inkcre.entity.block_ids": block_ids,
                "inkcre.entity.relation_ids": relation_ids,
                "inkcre.entity.read.count": block_ids.len()+relation_ids.len(),
            })
            .as_object()
            .expect("metadata object")
            .clone(),
        );
        Ok(Value::Array(
            input
                .entities
                .into_iter()
                .map(|r| {
                    if r.kind == "block" {
                        records
                            .blocks
                            .get(&r.id)
                            .map(|b| json!(b))
                            .unwrap_or(Value::Null)
                    } else {
                        records
                            .relations
                            .get(&r.id)
                            .map(|b| json!(b))
                            .unwrap_or(Value::Null)
                    }
                })
                .collect(),
        ))
    }
}
