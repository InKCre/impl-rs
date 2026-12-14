use crate::{
    Result,
    capture::{Page, Provider},
    conflict, db, graph, invalid,
    schema::*,
};
use inkcre_core::{Core, source::Source};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Collect {
    #[serde(default)]
    full: bool,
    #[serde(default = "forty")]
    result_limit: usize,
}
fn forty() -> usize {
    40
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Backfill {
    #[serde(default)]
    skip: usize,
    #[serde(default = "two_hundred")]
    limit: usize,
    #[serde(default = "fifty")]
    page_size: usize,
}
fn two_hundred() -> usize {
    200
}
fn fifty() -> usize {
    50
}
async fn locked(c: &mut sqlx::PgConnection, source: &Source) -> Result<Value> {
    let (kind, config, state): (String, Value, Value) =
        sqlx::query_as("SELECT type,config,state FROM inkcre.sources WHERE id=$1 FOR UPDATE")
            .bind(source.id)
            .fetch_optional(c)
            .await
            .map_err(db)?
            .ok_or_else(|| conflict("Twitter Source missing"))?;
    if kind != SOURCE || config != source.config {
        return Err(conflict("Twitter Source configuration changed"));
    }
    if !state.is_object() {
        return Err(invalid("Twitter Source state must be an object"));
    }
    Ok(state)
}
async fn persist_bookmarks(
    connection: &mut sqlx::PgConnection,
    page: &Page,
    selected: &[String],
) -> Result<()> {
    let batch = page.batch.selected(selected)?;
    let user = &page.bookmark_user_id;
    let result = graph::persist(connection, &batch, true, Some(user)).await?;
    let actor = result.block_ids["users"][user];
    let targets: Vec<_> = selected
        .iter()
        .map(|id| result.block_ids["posts"][id])
        .collect();
    // The reconciliation lock is held until the caller commits its Source cursor.
    sqlx::query(
        "INSERT INTO inkcre.relations(from_,to_,content)
         SELECT DISTINCT $1,target,'bookmarks' FROM unnest($2::integer[]) AS target
         WHERE NOT EXISTS (SELECT 1 FROM inkcre.relations
                           WHERE from_=$1 AND to_=target AND content='bookmarks')",
    )
    .bind(actor)
    .bind(targets)
    .execute(connection)
    .await
    .map_err(db)?;
    Ok(())
}
pub async fn run(
    core: &Core,
    source: Source,
    job: i64,
    config: Value,
    backfill: bool,
) -> Result<Value> {
    let api = Provider::new(core).await?;
    let result = execute(core, source, job, config, backfill, &api).await;
    let closed = api.close().await;
    result.and_then(|state| closed.map(|_| state))
}
async fn execute(
    core: &Core,
    source: Source,
    job: i64,
    config: Value,
    backfill: bool,
    api: &Provider,
) -> Result<Value> {
    if backfill {
        return history(core, &source, job, api, config).await;
    }
    let config: Collect =
        serde_json::from_value(config).map_err(|_| invalid("Invalid bookmark collect config"))?;
    if !(5..=100).contains(&config.result_limit) {
        return Err(invalid("Invalid bookmark result limit"));
    }
    let mut state = core
        .job_get(job)
        .await
        .map_err(|_| conflict("Twitter Job read failed"))?
        .ok_or_else(|| conflict("Twitter Job missing"))?
        .state;
    let page = state["page"].as_str().map(str::to_owned);
    let response = api.bookmarks(page.as_deref(), config.result_limit).await?;
    let mut tx = core.pool().begin().await.map_err(db)?;
    let mut source_state = locked(&mut tx, &source).await?;
    api.guard_in(&mut tx).await?;
    let selected = if !config.full {
        let latest = source_state["latest_tweet_id"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| {
                source_state["latest_tweet_id"]
                    .as_i64()
                    .map(|id| id.to_string())
            })
            .unwrap_or_default();
        let end = response
            .primary
            .iter()
            .position(|id| id == &latest)
            .unwrap_or(response.primary.len());
        &response.primary[..end]
    } else {
        &response.primary
    };
    if !selected.is_empty() {
        persist_bookmarks(&mut tx, &response, selected).await?;
    }
    if !config.full
        && let Some(latest) = response.primary.first()
    {
        source_state["latest_tweet_id"] = json!(latest);
        sqlx::query("UPDATE inkcre.sources SET state=$2 WHERE id=$1")
            .bind(source.id)
            .bind(source_state)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
    }
    tx.commit().await.map_err(db)?;
    if config.full
        && let Some(next) = response.next.filter(|next| Some(next) != page.as_ref())
    {
        state["page"] = json!(next)
    }
    Ok(state)
}
async fn history(
    core: &Core,
    source: &Source,
    job: i64,
    api: &Provider,
    value: Value,
) -> Result<Value> {
    let config: Backfill =
        serde_json::from_value(value).map_err(|_| invalid("Invalid bookmark backfill config"))?;
    if config.skip > 10000
        || !(1..=1000).contains(&config.limit)
        || !(1..=100).contains(&config.page_size)
    {
        return Err(invalid("Invalid bookmark backfill range"));
    }
    let mut page = None;
    let (mut scanned, mut saved, mut pages) = (0, 0, 0);
    let end = config.skip + config.limit;
    let mut cursors = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut state = json!({"scanned":0,"saved":0,"pages":0,"exhausted":false});
    core.job_patch_state(job, &state)
        .await
        .map_err(|_| conflict("Twitter Job report failed"))?;
    while scanned < end {
        let response = api
            .bookmarks(page.as_deref(), config.page_size.min(end - scanned))
            .await?;
        let ids = &response.primary;
        let unique: BTreeSet<_> = ids.iter().cloned().collect();
        if unique.len() != ids.len() || !seen.is_disjoint(&unique) {
            return Err(conflict(
                "Bookmark ordering changed during backfill; retry explicitly",
            ));
        }
        if response
            .next
            .as_ref()
            .is_some_and(|next| cursors.contains(next))
        {
            return Err(conflict("X repeated bookmark pagination token"));
        }
        if ids.is_empty() && response.next.as_ref().is_some_and(|next| !next.is_empty()) {
            return Err(conflict("X returned an empty page with continuation"));
        }
        let start = config.skip.saturating_sub(scanned).min(ids.len());
        let stop = (end - scanned).min(ids.len());
        let selected = &ids[start..stop];
        if !selected.is_empty() {
            let mut tx = core.pool().begin().await.map_err(db)?;
            locked(&mut tx, source).await?;
            api.guard_in(&mut tx).await?;
            persist_bookmarks(&mut tx, &response, selected).await?;
            tx.commit().await.map_err(db)?;
        }
        seen.extend(unique);
        scanned += ids.len();
        saved += selected.len();
        pages += 1;
        page = response.next.filter(|next| !next.is_empty());
        state = json!({"scanned":scanned,"saved":saved,"pages":pages,"exhausted":page.is_none(),"next_page":page});
        core.job_patch_state(job, &state)
            .await
            .map_err(|_| conflict("Twitter Job report failed"))?;
        if let Some(next) = &page {
            cursors.insert(next.clone());
        } else {
            break;
        }
    }
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "requires an isolated, initialized INKCRE_TEST_DATABASE_URL"]
    async fn bookmarks_and_explicit_profiles_are_the_only_user_writers() {
        let url = std::env::var("INKCRE_TEST_DATABASE_URL").unwrap();
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        let mut tx = pool.begin().await.unwrap();
        let prefix = uuid::Uuid::new_v4().as_u128();
        let [actor, author, post, quote] =
            ["1", "2", "3", "4"].map(|tail| format!("{prefix}{tail}"));
        let page = Page {
            bookmark_user_id: actor.clone(), primary: vec![post.clone()], next: None,
            batch: Batch::parse(json!({
                "users":[{"id":author,"name":"Incidental","handle":"incidental","bio":{"text":"omitted"}}],
                "posts":[{"id":post,"authorId":author,"createdAt":"2026-01-01T00:00:00Z","quote":{"postId":quote}},
                         {"id":quote,"authorId":actor,"createdAt":"2026-01-01T00:00:00Z"}]
            })).unwrap(),
        };
        let first = graph::persist(&mut tx, &page.batch, false, None)
            .await
            .unwrap();
        assert!(!first.block_ids.contains_key("users"));
        let post_id = first.block_ids["posts"][&post];
        let quote_id = first.block_ids["posts"][&quote];
        for _ in 0..2 {
            persist_bookmarks(&mut tx, &page, &page.primary)
                .await
                .unwrap();
        }
        let memberships: Vec<(String, i32)> = sqlx::query_as(
            "SELECT b.content,r.to_ FROM inkcre.relations r JOIN inkcre.blocks b ON b.id=r.from_
             WHERE r.to_=ANY($1) AND r.content='bookmarks'",
        )
        .bind([post_id, quote_id].as_slice())
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        assert_eq!(
            memberships,
            vec![(json!({"id":actor}).to_string(), post_id)]
        );
        let profile =
            Batch::parse(json!({"users":[{"id":author,"name":"Selected","handle":"saved"}]}))
                .unwrap();
        let saved = graph::persist(&mut tx, &profile, false, None)
            .await
            .unwrap();
        let user_id = saved.block_ids["users"][&author];
        let edges: Vec<i32> =
            sqlx::query_scalar("SELECT to_ FROM inkcre.relations WHERE from_=$1 ORDER BY to_")
                .bind(post_id)
                .fetch_all(&mut *tx)
                .await
                .unwrap();
        assert_eq!(edges, vec![quote_id, user_id]);
        let replay = graph::persist(&mut tx, &page.batch, false, None)
            .await
            .unwrap();
        assert!(replay.changed.is_empty());
        assert_eq!(replay.block_ids["users"][&author], user_id);
        tx.rollback().await.unwrap();
    }
}
