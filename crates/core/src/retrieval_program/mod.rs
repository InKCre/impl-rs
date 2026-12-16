//! Read-only execution of core.retrieval_program.v1.
mod feature;
mod propagation;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub use feature::{Feature, FeatureQuery};
use propagation::Propagation;
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};

use crate::{Core, Direction, Error, Result};

pub(crate) const MAX_REASONS: usize = 8;
pub const CAPABILITY: &str = "core.retrieval_program.v1";

#[derive(
    Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, JsonSchema,
)]
#[serde(try_from = "String", into = "String")]
#[schemars(with = "String")]
pub enum Entity {
    Block(i32),
    Relation(i32),
}

impl TryFrom<String> for Entity {
    type Error = &'static str;

    fn try_from(value: String) -> std::result::Result<Self, Self::Error> {
        let (kind, text) = value.split_once(':').ok_or("invalid entity reference")?;
        let id = text.parse::<i32>().map_err(|_| "invalid entity ID")?;
        if id <= 0 || id.to_string() != text {
            return Err("entity ID must be canonical");
        }
        match kind {
            "block" => Ok(Self::Block(id)),
            "relation" => Ok(Self::Relation(id)),
            _ => Err("invalid entity type"),
        }
    }
}

impl From<Entity> for String {
    fn from(value: Entity) -> Self {
        match value {
            Entity::Block(id) => format!("block:{id}"),
            Entity::Relation(id) => format!("relation:{id}"),
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub program: Program,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Program {
    #[schemars(range(min = 1, max = 1))]
    version: u32,
    #[schemars(length(min = 1, max = 16))]
    steps: Vec<Step>,
    output: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Step {
    Seed {
        id: String,
        #[schemars(length(min = 1, max = 100))]
        entities: Vec<Entity>,
    },
    Feature {
        id: String,
        #[serde(flatten)]
        query: FeatureQuery,
    },
    Propagate {
        id: String,
        #[serde(flatten)]
        options: Propagation,
    },
    Expand {
        id: String,
        #[serde(flatten)]
        options: Expand,
    },
    Fuse {
        id: String,
        #[serde(flatten)]
        options: Fuse,
    },
    Filter {
        id: String,
        #[serde(flatten)]
        options: Filter,
    },
}

impl Step {
    fn id(&self) -> &String {
        match self {
            Self::Seed { id, .. }
            | Self::Feature { id, .. }
            | Self::Propagate { id, .. }
            | Self::Expand { id, .. }
            | Self::Fuse { id, .. }
            | Self::Filter { id, .. } => id,
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Expand {
    from: String,
    #[serde(default = "five")]
    #[schemars(range(min = 1, max = 20))]
    seeds_limit: usize,
    #[serde(default)]
    direction: Direction,
    #[serde(default, deserialize_with = "non_null")]
    #[schemars(with = "Vec<String>")]
    relation_contents: Option<BTreeSet<String>>,
    #[serde(default = "twenty")]
    #[schemars(range(min = 1, max = 100))]
    limit: usize,
    #[serde(default = "edge_budget")]
    #[schemars(range(min = 1, max = 10000))]
    max_edges: usize,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Fuse {
    #[schemars(length(min = 1, max = 8))]
    inputs: Vec<String>,
    #[serde(default = "sixty", deserialize_with = "deserialize_step_numbers")]
    k: f64,
    #[serde(default, deserialize_with = "non_null_step_numbers")]
    #[schemars(with = "Vec<f64>")]
    weights: Option<Vec<f64>>,
    #[serde(default = "twenty")]
    #[schemars(range(min = 1, max = 100))]
    limit: usize,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum EntityType {
    Block,
    Relation,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Filter {
    from: String,
    #[serde(default, deserialize_with = "non_null")]
    #[schemars(with = "EntityType")]
    entity_type: Option<EntityType>,
    #[serde(default, deserialize_with = "non_null")]
    #[schemars(with = "String")]
    resolver: Option<String>,
    #[serde(default, deserialize_with = "non_null")]
    #[schemars(with = "i32", range(min = 1))]
    storage: Option<i32>,
    #[serde(default)]
    #[schemars(with = "Vec<Entity>")]
    exclude: HashSet<Entity>,
    #[serde(default)]
    exclude_from: Vec<String>,
    #[serde(default = "twenty")]
    #[schemars(range(min = 1, max = 100))]
    limit: usize,
}

fn five() -> usize {
    5
}
fn twenty() -> usize {
    20
}
fn sixty() -> f64 {
    60.0
}

fn edge_budget() -> usize {
    2000
}

fn non_null<'de, D, T>(input: D) -> std::result::Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(input).map(Some)
}

fn non_null_step_numbers<'de, D, T>(input: D) -> std::result::Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    deserialize_step_numbers(input).map(Some)
}

// Tagged, flattened steps buffer input. Recover serde_json's arbitrary-precision
// number representation before decoding fields that contain decimal numbers.
fn deserialize_step_numbers<'de, D, T>(input: D) -> std::result::Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let value = serde_json::Value::deserialize(input)?;
    serde_json::from_value(value).map_err(serde::de::Error::custom)
}

fn invalid(message: &str) -> Error {
    Error::InvalidInput(message.into())
}

impl Program {
    pub fn validate(&self) -> Result<()> {
        if self.version != 1 || !(1..=16).contains(&self.steps.len()) {
            return Err(invalid(
                "retrieval program requires version 1 and 1..=16 steps",
            ));
        }
        let mut seen = HashSet::new();
        for step in &self.steps {
            let previous = |id: &String| seen.contains(id);
            let valid = match step {
                Step::Seed { entities, .. } => (1..=100).contains(&entities.len()),
                Step::Feature { query, .. } => query.validate().is_ok(),
                Step::Propagate { options: p, .. } => previous(&p.from) && p.validate(),
                Step::Expand { options: e, .. } => {
                    previous(&e.from)
                        && (1..=20).contains(&e.seeds_limit)
                        && (1..=100).contains(&e.limit)
                        && (1..=10000).contains(&e.max_edges)
                }
                Step::Fuse { options: f, .. } => {
                    (1..=8).contains(&f.inputs.len())
                        && f.inputs.iter().all(previous)
                        && (0.0..=1000.0).contains(&f.k)
                        && (1..=100).contains(&f.limit)
                        && f.weights.as_ref().is_none_or(|weights| {
                            weights.len() == f.inputs.len()
                                && weights.iter().all(|w| (0.0..=100.0).contains(w))
                        })
                }
                Step::Filter { options: f, .. } => {
                    previous(&f.from)
                        && f.exclude_from.iter().all(previous)
                        && (1..=100).contains(&f.limit)
                        && f.resolver.as_ref().is_none_or(|r| !r.trim().is_empty())
                        && f.storage.is_none_or(|id| id > 0)
                }
            };
            if !valid || step.id().trim().is_empty() || !seen.insert(step.id()) {
                return Err(invalid(&format!("invalid retrieval step {:?}", step.id())));
            }
        }
        if !seen.contains(&self.output) {
            return Err(invalid("retrieval program output must name a step"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Reason {
    Seed {
        rank: usize,
    },
    Feature {
        feature: Feature,
        rank: usize,
        #[serde(skip_serializing_if = "Option::is_none")]
        score: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        profile: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        excerpt: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        evidence: Option<LexicalEvidence>,
    },
    Propagation {
        seed: Entity,
        blocks: Vec<Entity>,
        relations: Vec<Entity>,
        contribution: f64,
    },
    Structure {
        from: Entity,
        relation: Entity,
        direction: Direction,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct LexicalEvidence {
    kind: String,
    entity: Entity,
}

#[derive(Clone, Serialize, JsonSchema)]
pub struct Item {
    pub entity: Entity,
    pub score: f64,
    pub reasons: Vec<Reason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Found,
    NotFound,
    LimitReached,
    Failed,
}

#[derive(Clone, Copy, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DecisionUsed {
    Rules,
    Model,
    RulesFallback,
}

#[derive(Serialize, JsonSchema)]
pub struct FeatureError {
    pub feature: Feature,
    pub code: &'static str,
    pub message: String,
}

#[derive(Serialize, JsonSchema)]
pub struct StepSummary {
    id: String,
    op: &'static str,
    status: Status,
    count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    decision: Option<DecisionUsed>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model_calls: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    similarity_missing: Option<usize>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    errors: Vec<FeatureError>,
    #[serde(skip_serializing_if = "Option::is_none")]
    deterministic: Option<bool>,
}

#[derive(Serialize, JsonSchema)]
pub struct ProgramResult {
    pub status: Status,
    pub deterministic: bool,
    pub items: Vec<Item>,
    pub steps: Vec<StepSummary>,
}

struct StepResult {
    items: Vec<Item>,
    status: Status,
    errors: Vec<FeatureError>,
    propagation: Option<propagation::Stats>,
}

impl StepResult {
    fn new(items: Vec<Item>) -> Self {
        Self {
            status: if items.is_empty() {
                Status::NotFound
            } else {
                Status::Found
            },
            items,
            errors: Vec::new(),
            propagation: None,
        }
    }
}

fn ranked(mut items: Vec<Item>, limit: usize) -> Vec<Item> {
    items.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.entity.cmp(&b.entity)));
    items.truncate(limit);
    items
}

fn rrf<'a>(inputs: impl IntoIterator<Item = (&'a [Item], f64)>, k: f64, limit: usize) -> Vec<Item> {
    let mut items = BTreeMap::new();
    for (input, weight) in inputs {
        for (index, candidate) in input.iter().enumerate() {
            let item = items.entry(candidate.entity).or_insert_with(|| Item {
                entity: candidate.entity,
                score: 0.0,
                reasons: Vec::new(),
                label: None,
            });
            item.score += weight / (k + (index + 1) as f64);
            if item.label.is_none() {
                item.label.clone_from(&candidate.label);
            }
            for reason in &candidate.reasons {
                if item.reasons.len() < MAX_REASONS && !item.reasons.contains(reason) {
                    item.reasons.push(reason.clone());
                }
            }
        }
    }
    ranked(items.into_values().collect(), limit)
}

fn seed(entities: &[Entity]) -> Vec<Item> {
    let mut seen = HashSet::new();
    entities
        .iter()
        .copied()
        .filter(|entity| seen.insert(*entity))
        .enumerate()
        .map(|(index, entity)| Item {
            entity,
            score: 1.0 / (index + 1) as f64,
            reasons: vec![Reason::Seed { rank: index + 1 }],
            label: None,
        })
        .collect()
}

struct Edge {
    relation: i32,
    neighbor: i32,
    direction: Direction,
    content: String,
}

impl Core {
    async fn retrieval_block_label(&self, block: crate::Block) -> String {
        let entity = Entity::Block(block.id);
        self.knowledge()
            .from_block(block)
            .get_label(false)
            .await
            .unwrap_or_else(|_| entity.into())
    }

    pub async fn run_retrieval_program(&self, program: Program) -> Result<ProgramResult> {
        program.validate()?;
        let mut outputs = HashMap::<String, Vec<Item>>::new();
        let mut steps = Vec::with_capacity(program.steps.len());
        let mut deterministic = true;
        for step in program.steps {
            let id = step.id().clone();
            let (op, result) = match step {
                Step::Seed { entities, .. } => (
                    "seed",
                    StepResult::new(self.existing_seeds(&entities).await?),
                ),
                Step::Feature { query, .. } => {
                    let result = self.query_features(query).await?;
                    (
                        "feature",
                        StepResult {
                            items: result.items,
                            status: result.status,
                            errors: result.errors,
                            propagation: None,
                        },
                    )
                }
                Step::Propagate { options: p, .. } => {
                    ("propagate", self.propagate(&outputs[&p.from], &p).await?)
                }
                Step::Expand { options: e, .. } => {
                    ("expand", self.expand(&outputs[&e.from], &e).await?)
                }
                Step::Fuse { options: f, .. } => {
                    let inputs = f.inputs.iter().enumerate().map(|(i, id)| {
                        (
                            outputs[id].as_slice(),
                            f.weights.as_ref().map_or(1.0, |w| w[i]),
                        )
                    });
                    ("fuse", StepResult::new(rrf(inputs, f.k, f.limit)))
                }
                Step::Filter { options: f, .. } => {
                    ("filter", StepResult::new(self.filter(&outputs, f).await?))
                }
            };
            let stats = result.propagation;
            let step_deterministic = stats.as_ref().is_none_or(|stats| !stats.used_model);
            deterministic &= step_deterministic;
            steps.push(StepSummary {
                id: id.clone(),
                op,
                status: result.status,
                count: result.items.len(),
                decision: stats.as_ref().map(|s| s.decision),
                model_calls: stats.as_ref().map(|s| s.model_calls),
                similarity_missing: stats.as_ref().and_then(|s| s.similarity_missing),
                deterministic: stats.as_ref().map(|_| step_deterministic),
                errors: result.errors,
            });
            outputs.insert(id, result.items);
        }
        let items = outputs.remove(&program.output).expect("validated output");
        let status = if steps.iter().any(|s| s.status == Status::LimitReached) {
            Status::LimitReached
        } else if !items.is_empty() {
            Status::Found
        } else if steps.iter().any(|s| s.status == Status::Failed) {
            Status::Failed
        } else {
            Status::NotFound
        };
        Ok(ProgramResult {
            status,
            deterministic,
            items,
            steps,
        })
    }

    async fn existing_seeds(&self, entities: &[Entity]) -> Result<Vec<Item>> {
        if entities.is_empty() {
            return Ok(Vec::new());
        }
        let mut blocks = Vec::new();
        let mut relations = Vec::new();
        for entity in entities {
            match *entity {
                Entity::Block(id) => blocks.push(id),
                Entity::Relation(id) => relations.push(id),
            }
        }
        let records = self.entity_records(&blocks, &relations).await?;
        let existing: Vec<_> = entities
            .iter()
            .copied()
            .filter(|entity| match entity {
                Entity::Block(id) => records.blocks.contains_key(id),
                Entity::Relation(id) => records.relations.contains_key(id),
            })
            .collect();
        Ok(seed(&existing))
    }

    async fn block_seeds(&self, input: &[Item], limit: usize) -> Result<Vec<i32>> {
        let relations: Vec<_> = input
            .iter()
            .filter_map(|item| match item.entity {
                Entity::Relation(id) => Some(id),
                Entity::Block(_) => None,
            })
            .collect();
        let records = self.entity_records(&[], &relations).await?;
        let mut seen = HashSet::new();
        let mut blocks = Vec::new();
        for item in input {
            let endpoints = match item.entity {
                Entity::Block(id) => [Some(id), None],
                Entity::Relation(id) => records
                    .relations
                    .get(&id)
                    .map_or([None, None], |r| [r.from_, r.to_]),
            };
            for id in endpoints.into_iter().flatten() {
                if seen.insert(id) {
                    blocks.push(id);
                    if blocks.len() == limit {
                        return Ok(blocks);
                    }
                }
            }
        }
        Ok(blocks)
    }

    async fn retrieval_edges(
        &self,
        nodes: &[i32],
        direction: Direction,
        contents: Option<&BTreeSet<String>>,
        disabled: &[&str],
        remaining: usize,
    ) -> Result<(Vec<Vec<Edge>>, bool)> {
        if nodes.is_empty() {
            return Ok((Vec::new(), false));
        }
        let contents = contents.map(|values| values.iter().map(String::as_str).collect::<Vec<_>>());
        let mut rows: Vec<(i64, i32, i32, i32, String)> = sqlx::query_as(
            "SELECT nodes.pos, edge.id, edge.from_, edge.to_, edge.content
             FROM unnest($1::int[]) WITH ORDINALITY AS nodes(id, pos)
             CROSS JOIN LATERAL (
                 SELECT id, from_, to_, content FROM inkcre.relations
                 WHERE from_ <> to_
                   AND (($2 <> 'in' AND from_ = nodes.id) OR ($2 <> 'out' AND to_ = nodes.id))
                   AND ($3::text[] IS NULL OR content = ANY($3))
                   AND NOT (content = ANY($4::text[]))
                 ORDER BY id LIMIT $5
             ) edge
             ORDER BY nodes.pos, edge.id LIMIT $5",
        )
        .bind(nodes)
        .bind(direction.as_str())
        .bind(contents)
        .bind(disabled)
        .bind((remaining + 1) as i64)
        .fetch_all(self.pool())
        .await?;
        // A sentinel excludes its whole node and all following nodes.
        let exhausted = rows.len() > remaining;
        let complete = if exhausted {
            let (pos, ..) = rows.pop().expect("edge budget sentinel");
            rows.truncate(rows.partition_point(|row| row.0 < pos));
            pos as usize - 1
        } else {
            nodes.len()
        };
        let mut batch: Vec<Vec<Edge>> = (0..complete).map(|_| Vec::new()).collect();
        for (pos, relation, from, to, content) in rows {
            let index = pos as usize - 1;
            let (neighbor, direction) = if from == nodes[index] {
                (to, Direction::Out)
            } else {
                (from, Direction::In)
            };
            batch[index].push(Edge {
                relation,
                neighbor,
                direction,
                content,
            });
        }
        Ok((batch, exhausted))
    }

    async fn expand(&self, input: &[Item], options: &Expand) -> Result<StepResult> {
        let seeds = self.block_seeds(input, options.seeds_limit).await?;
        let mut neighbors = BTreeMap::new();
        let (batch, exhausted) = self
            .retrieval_edges(
                &seeds,
                options.direction,
                options.relation_contents.as_ref(),
                &[],
                options.max_edges,
            )
            .await?;
        for (index, (&node, edges)) in seeds.iter().zip(batch).enumerate() {
            for edge in edges {
                if seeds.contains(&edge.neighbor) {
                    continue;
                }
                let item = neighbors.entry(edge.neighbor).or_insert_with(|| Item {
                    entity: Entity::Block(edge.neighbor),
                    score: 1.0 / (index + 1) as f64,
                    reasons: Vec::new(),
                    label: None,
                });
                if item.reasons.len() < MAX_REASONS {
                    item.reasons.push(Reason::Structure {
                        from: Entity::Block(node),
                        relation: Entity::Relation(edge.relation),
                        direction: edge.direction,
                    });
                }
            }
        }
        let mut result = StepResult::new(ranked(neighbors.into_values().collect(), options.limit));
        if exhausted {
            result.status = Status::LimitReached;
        }
        Ok(result)
    }

    async fn filter(
        &self,
        outputs: &HashMap<String, Vec<Item>>,
        mut filter: Filter,
    ) -> Result<Vec<Item>> {
        for id in filter.exclude_from {
            filter
                .exclude
                .extend(outputs[&id].iter().map(|item| item.entity));
        }
        let input = &outputs[&filter.from];
        let metadata = filter.resolver.is_some() || filter.storage.is_some();
        let records = if metadata {
            let ids: Vec<_> = input
                .iter()
                .filter_map(|item| match item.entity {
                    Entity::Block(id) if !filter.exclude.contains(&item.entity) => Some(id),
                    _ => None,
                })
                .collect();
            self.entity_records(&ids, &[]).await?.blocks
        } else {
            HashMap::new()
        };
        let mut items = Vec::new();
        for item in input {
            if filter.exclude.contains(&item.entity) {
                continue;
            }
            match item.entity {
                Entity::Block(id) if !matches!(filter.entity_type, Some(EntityType::Relation)) => {
                    if metadata {
                        let Some(block) = records.get(&id) else {
                            continue;
                        };
                        if filter
                            .resolver
                            .as_ref()
                            .is_some_and(|r| *r != block.resolver)
                            || filter.storage.is_some_and(|s| Some(s) != block.storage)
                        {
                            continue;
                        }
                    }
                }
                Entity::Relation(_)
                    if !matches!(filter.entity_type, Some(EntityType::Block))
                        && filter.resolver.is_none()
                        && filter.storage.is_none() => {}
                _ => continue,
            }
            items.push(item.clone());
            if items.len() == filter.limit {
                break;
            }
        }
        Ok(items)
    }
}
