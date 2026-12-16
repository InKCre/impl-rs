use std::time::Duration;

use inkcre_core::{
    Core, Error,
    lexical::BlockFilters,
    retrieval_program::{Feature, FeatureQuery, Request},
};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{Result, after, limit, page, parse};
use crate::routes::AppState;

pub(super) fn tools() -> [Value; 2] {
    let filters = schemars::schema_for!(BlockFilters);
    // Preserve local schema references when embedding the filters in the tool schema.
    let mut filter = serde_json::to_value(filters).expect("filter schema");
    let definitions = filter
        .as_object_mut()
        .expect("filter schema object")
        .remove("$defs");
    filter
        .as_object_mut()
        .expect("filter schema object")
        .remove("$schema");
    let mut schema = json!({
        "type":"object","additionalProperties":false,
        "properties":{
            "query":{"type":["string","null"]},
            "features":{"type":["array","null"],"uniqueItems":true,"maxItems":2,"items":{"enum":["lexical","semantic"]}},
            "filters":{"anyOf":[filter,{"type":"null"}]},
            "limit":{"type":"integer","minimum":1,"maximum":100,"default":20},
            "cursor":{"type":["string","null"],"maxLength":16384},
            "source_scopes":{"type":"array","maxItems":4,"items":{
                "type":"object","required":["block"],"additionalProperties":false,
                "properties":{"block":{"type":"integer"},"options":{"type":"object"}}
            }},
            "include_info_base":{"type":"boolean","default":true}
        }
    });
    if let Some(definitions) = definitions {
        schema["$defs"] = definitions;
    }
    [
        json!({
            "name":"query",
            "description":"Find ranked entities by lexical or semantic features. Text queries require features and disallow cursors. Without text, use exact Block filters and paginate by ID. Lexical queries may also search explicit live Source scopes.",
            "inputSchema":schema,
            "annotations":{"readOnlyHint":true,"destructiveHint":false,"openWorldHint":true}
        }),
        json!({
            "name":"run_retrieval_program",
            "description":"Execute a read-only v1 retrieval program and return ranked evidence, reasons, and per-step status.",
            "inputSchema":schemars::schema_for!(Request),
            "annotations":{"readOnlyHint":true,"destructiveHint":false,"openWorldHint":false}
        }),
    ]
}

#[derive(Deserialize)]
struct SourceScope {
    block: i32,
    #[serde(default)]
    options: Map<String, Value>,
}

pub(super) async fn run_program(core: &Core, args: Value) -> Result<Value> {
    let request: Request = parse(args)?;
    core.run_retrieval_program(request.program)
        .await
        .map(|result| json!(result))
        .map_err(|error| error.to_string())
}

pub(super) async fn query(state: &AppState, args: Value) -> Result<Value> {
    let count = limit(&args, 100)?;
    let core = &state.core;
    let filters: Option<BlockFilters> = parse(args["filters"].clone())?;
    let features: Option<Vec<Feature>> = parse(args["features"].clone())?;
    let scopes: Vec<SourceScope> = args
        .get("source_scopes")
        .cloned()
        .map(parse)
        .transpose()?
        .unwrap_or_default();
    let include_info_base = args["include_info_base"].as_bool().unwrap_or(true);
    let Some(text) = args["query"]
        .as_str()
        .map(str::trim)
        .filter(|q| !q.is_empty())
    else {
        if features.is_some() || !scopes.is_empty() || !include_info_base {
            return Err("Condition query does not accept features or Source scopes".into());
        }
        return query_conditions(core, &args, filters, count).await;
    };
    let features = features
        .filter(|features| !features.is_empty())
        .ok_or("Text query requires features")?;
    if count > 50 || !args["cursor"].is_null() {
        return Err("Text query requires limit 1..=50 and does not accept cursor".into());
    }
    if (!scopes.is_empty() && !features.contains(&Feature::Lexical))
        || (!include_info_base && (scopes.is_empty() || features.len() != 1 || filters.is_some()))
    {
        return Err("Source scopes require lexical; Source-only queries omit Block filters and other features".into());
    }
    let request = FeatureQuery {
        query: text.into(),
        features,
        limit: count,
        filters: filters.clone(),
        profile: None,
    };
    request.validate().map_err(|error| error.to_string())?;
    let (local, source_results) = tokio::join!(
        async {
            if include_info_base {
                core.query_features(request).await.map(Some)
            } else {
                Ok(None)
            }
        },
        query_sources(state, scopes, text, count),
    );
    let mut payload = json!({"results":[],"errors":[]});
    if let Some(result) = local.map_err(|error| error.to_string())? {
        payload["results"] = json!(result.items);
        payload["errors"] = json!(result.errors);
        if result.empty_lexical {
            payload["lexical_index_coverage"] = json!(
                core.lexical_projection_coverage(filters.as_ref())
                    .await
                    .ok()
            );
        }
    }
    if !source_results.is_empty() {
        payload["source_results"] = json!(source_results);
    }
    Ok(payload)
}

async fn query_conditions(
    core: &Core,
    args: &Value,
    filters: Option<BlockFilters>,
    count: usize,
) -> Result<Value> {
    let filters = filters
        .filter(|f| f.resolver.is_some() || f.storage.is_some())
        .ok_or("Filters required")?;
    let scope = json!({"tool":"query","branch":"conditions","filters":filters});
    let key = after(args, &scope)?
        .map(|k| k.as_i64().ok_or("Invalid cursor"))
        .transpose()?;
    let mut rows = core
        .discover_blocks(
            filters.resolver.as_ref().map(|p| p.eq.as_str()),
            filters.storage.as_ref().map(|p| p.eq),
            key,
            count as i64,
        )
        .await
        .map_err(|_| "Metadata query failed")?;
    for row in &mut rows {
        row["entity"] = json!(format!("block:{}", row["id"]));
    }
    Ok(page(rows, count, scope))
}

async fn query_sources(
    state: &AppState,
    scopes: Vec<SourceScope>,
    text: &str,
    limit: usize,
) -> Vec<Value> {
    let mut tasks = tokio::task::JoinSet::new();
    for (index, scope) in scopes.into_iter().enumerate() {
        let state = state.clone();
        let text = text.to_owned();
        tasks.spawn(async move { (index, query_source(&state, scope, &text, limit).await) });
    }
    let mut results = tasks.join_all().await;
    results.sort_by_key(|(index, _)| *index);
    results.into_iter().map(|(_, result)| result).collect()
}

async fn query_source(state: &AppState, scope: SourceScope, text: &str, limit: usize) -> Value {
    let reference = format!("block:{}", scope.block);
    let error = |code, message| json!({"source":reference,"error":{"code":code,"message":message}});
    if text.chars().count() > 512 {
        return error("invalid_arguments", "Source query exceeds 512 characters");
    }
    let source = match state.core.source_for_block(scope.block).await {
        Ok(Some(source)) => source,
        Ok(None) => return error("not_found", "Source anchor does not exist"),
        Err(_) => return error("failed", "Source lookup failed"),
    };
    let Ok(Some(registration)) = state.source_registry.get(&source.type_) else {
        return error(
            "unavailable",
            "Source text search is unavailable on this Peer",
        );
    };
    if limit > 20 {
        return error("invalid_arguments", "Source search limit must be 1..=20");
    }
    let result = tokio::time::timeout(
        Duration::from_secs(15),
        registration
            .handler
            .search_text(&source, text, limit, Value::Object(scope.options)),
    )
    .await;
    match result {
        Ok(Ok(page)) => {
            let mut result = json!(page);
            if page.hits.len() > limit || result.to_string().len() > 12 * 1024 {
                return error("invalid_result", "Source result exceeds its budget");
            }
            result["source"] = json!(reference);
            result
        }
        Ok(Err(Error::InvalidInput(_))) => error("invalid_arguments", "Invalid Source options"),
        Ok(Err(Error::Unavailable(_) | Error::Unsupported(_))) => error(
            "unavailable",
            "Source text search is unavailable on this Peer",
        ),
        Ok(Err(_)) => error("failed", "Source text search failed"),
        Err(_) => error("timeout", "Source text search timed out"),
    }
}
