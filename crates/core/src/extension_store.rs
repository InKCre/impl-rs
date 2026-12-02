use crate::{Core, Error, Extension, Participation, Result};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction, types::Json};
use uuid::Uuid;

pub(crate) fn extension_name(name: &str) -> Result<()> {
    let parts: Vec<_> = name.split('/').collect();
    let valid = parts.len() == 2
        && parts.iter().all(|part| {
            !part.is_empty()
                && part.len() <= 64
                && part
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
                && part.as_bytes()[0] != b'-'
                && part.as_bytes()[part.len() - 1] != b'-'
        });
    if !valid {
        return Err(Error::InvalidInput(
            "extension must be a canonical namespace/name".into(),
        ));
    }
    Ok(())
}

async fn lock(tx: &mut Transaction<'_, Postgres>, name: &str) -> Result<()> {
    let locked: bool =
        sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1,0))")
            .bind(name)
            .fetch_one(&mut **tx)
            .await?;
    if !locked {
        return Err(Error::Conflict(
            "another extension operation is active".into(),
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
struct Installation {
    distribution: Option<String>,
    version: String,
    enabled: bool,
    config_schema: Option<Value>,
}

impl Installation {
    fn participation(self, name: String, peer_id: Uuid) -> Participation {
        Participation {
            name,
            peer_id,
            distribution: self.distribution,
            version: self.version,
            enabled: self.enabled,
            config_schema: self.config_schema,
        }
    }
}

async fn locked_installation(
    tx: &mut Transaction<'_, Postgres>,
    name: &str,
    peer_id: Uuid,
) -> Result<Option<(Value, Option<Json<Installation>>)>> {
    Ok(sqlx::query_as(
        "SELECT config, installations -> $2::uuid::text FROM inkcre.extensions WHERE name=$1 FOR UPDATE",
    )
    .bind(name)
    .bind(peer_id)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn patch_installation<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    name: &str,
    peer_id: Uuid,
    patch: Option<Value>,
    expected: Option<Value>,
) -> Result<Option<Participation>> {
    let updated: Option<Json<Installation>> =
        sqlx::query_scalar("SELECT inkcre.patch_extension_installation($1,$2,$3,$4)")
            .bind(name)
            .bind(peer_id)
            .bind(patch)
            .bind(expected)
            .fetch_one(executor)
            .await?;
    Ok(updated.map(|Json(entry)| entry.participation(name.to_owned(), peer_id)))
}

impl Core {
    pub async fn extensions(&self) -> Result<Vec<Extension>> {
        Ok(
            sqlx::query_as(
                "SELECT name,nickname,config,state FROM inkcre.extensions ORDER BY name",
            )
            .fetch_all(self.pool())
            .await?,
        )
    }
    pub async fn extension_get(&self, name: &str) -> Result<Option<Extension>> {
        Ok(
            sqlx::query_as(
                "SELECT name,nickname,config,state FROM inkcre.extensions WHERE name=$1",
            )
            .bind(name)
            .fetch_optional(self.pool())
            .await?,
        )
    }
    /// Ensure the deployment-wide identity without replacing config or producer state.
    pub async fn extension_ensure(&self, name: &str) -> Result<Extension> {
        extension_name(name)?;
        let mut tx = self.pool().begin().await?;
        lock(&mut tx, name).await?;
        sqlx::query("INSERT INTO inkcre.extensions(name) VALUES($1) ON CONFLICT(name) DO NOTHING")
            .bind(name)
            .execute(&mut *tx)
            .await?;
        let extension = sqlx::query_as(
            "SELECT name,nickname,config,state FROM inkcre.extensions WHERE name=$1",
        )
        .bind(name)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(extension)
    }
    /// Structural patch only. Use `extension_patch_config_for_peer` for exact-schema admission.
    pub async fn extension_patch_config(&self, name: &str, patch: &Value) -> Result<Extension> {
        self.write_extension_config(name, None, patch, false).await
    }
    /// Validate against this Peer's exact selected Distribution; never merge schemas.
    pub async fn extension_patch_config_for_peer(
        &self,
        name: &str,
        peer_id: Uuid,
        patch: &Value,
    ) -> Result<Extension> {
        self.write_extension_config(name, Some(peer_id), patch, false)
            .await
    }

    pub async fn extension_replace_config_for_peer(
        &self,
        name: &str,
        peer_id: Uuid,
        config: &Value,
    ) -> Result<Extension> {
        self.write_extension_config(name, Some(peer_id), config, true)
            .await
    }

    async fn write_extension_config(
        &self,
        name: &str,
        peer_id: Option<Uuid>,
        patch: &Value,
        replace: bool,
    ) -> Result<Extension> {
        let patch = patch.as_object().ok_or_else(|| {
            Error::InvalidInput("extension config patch must be an object".into())
        })?;
        let mut tx = self.pool().begin().await?;
        lock(&mut tx, name).await?;
        let mut extension: Extension = sqlx::query_as(
            "SELECT name,nickname,config,state FROM inkcre.extensions WHERE name=$1 FOR UPDATE",
        )
        .bind(name)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound("extension"))?;
        let config = extension.config.as_object_mut().ok_or_else(|| {
            Error::InvalidInput("persisted extension config is not an object".into())
        })?;
        if replace {
            config.clear();
        }
        config.extend(patch.clone());
        if let Some(peer_id) = peer_id {
            // The extension row is already locked while its shared configuration is validated.
            let selected: Option<Json<Installation>> = sqlx::query_scalar(
                "SELECT installations -> $2::uuid::text FROM inkcre.extensions WHERE name=$1",
            )
            .bind(name)
            .bind(peer_id)
            .fetch_one(&mut *tx)
            .await?;
            let Json(selected) = selected.ok_or(Error::NotFound("extension participation"))?;
            let schema = selected.config_schema.ok_or_else(|| {
                Error::Conflict(
                    "the exact selected distribution has no resolved configuration schema".into(),
                )
            })?;
            crate::models::validate_json(&schema, &extension.config)?;
        }
        sqlx::query("UPDATE inkcre.extensions SET config=$2 WHERE name=$1")
            .bind(name)
            .bind(&extension.config)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(extension)
    }
    /// Replace the complete producer object only when the caller owns it exclusively.
    /// Concurrent producers should use `extension_patch_state` to preserve other keys.
    pub async fn extension_set_state(&self, name: &str, state: &Value) -> Result<()> {
        if !state.is_object() {
            return Err(Error::InvalidInput(
                "extension state must be an object".into(),
            ));
        }
        let affected = sqlx::query("UPDATE inkcre.extensions SET state=$2 WHERE name=$1")
            .bind(name)
            .bind(state)
            .execute(self.pool())
            .await?
            .rows_affected();
        if affected == 0 {
            return Err(Error::NotFound("extension"));
        }
        Ok(())
    }
    /// Atomically merge top-level producer keys without copying an old state snapshot.
    pub async fn extension_patch_state(&self, name: &str, patch: &Value) -> Result<()> {
        if !patch.is_object() {
            return Err(Error::InvalidInput(
                "extension state patch must be an object".into(),
            ));
        }
        let affected =
            sqlx::query("UPDATE inkcre.extensions SET state=state||$2::jsonb WHERE name=$1")
                .bind(name)
                .bind(patch)
                .execute(self.pool())
                .await?
                .rows_affected();
        if affected == 0 {
            return Err(Error::NotFound("extension"));
        }
        Ok(())
    }
    pub async fn participations(&self, peer_id: Uuid) -> Result<Vec<Participation>> {
        let rows: Vec<(String, Json<Installation>)> = sqlx::query_as(
            "SELECT name, installations -> $1::uuid::text
             FROM inkcre.extensions WHERE installations ? $1::uuid::text ORDER BY name",
        )
        .bind(peer_id)
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|(name, Json(entry))| entry.participation(name, peer_id))
            .collect())
    }
    pub async fn participation_get(
        &self,
        name: &str,
        peer_id: Uuid,
    ) -> Result<Option<Participation>> {
        let selected: Option<Json<Installation>> = sqlx::query_scalar(
            "SELECT installations -> $2::uuid::text
             FROM inkcre.extensions WHERE name=$1 AND installations ? $2::uuid::text",
        )
        .bind(name)
        .bind(peer_id)
        .fetch_optional(self.pool())
        .await?;
        Ok(selected.map(|Json(entry)| entry.participation(name.to_owned(), peer_id)))
    }
    pub async fn participation_select(
        &self,
        name: &str,
        peer_id: Uuid,
        distribution: &str,
        version: &str,
        config_schema: Option<&Value>,
    ) -> Result<Participation> {
        extension_name(name)?;
        let version_parsed = semver::Version::parse(version)
            .map_err(|_| Error::InvalidInput("extension version must be semver".into()))?;
        if !version_parsed.build.is_empty()
            || distribution.trim().is_empty()
            || config_schema.is_some_and(|schema| !schema.is_object())
        {
            return Err(Error::InvalidInput(
                "invalid native distribution contract".into(),
            ));
        }
        if let Some(schema) = config_schema {
            jsonschema::options()
                .with_draft(jsonschema::Draft::Draft202012)
                .build(schema)
                .map_err(|_| {
                    Error::InvalidInput("invalid extension configuration schema".into())
                })?;
        }
        let mut tx = self.pool().begin().await?;
        lock(&mut tx, name).await?;
        // Peer deletion locks the Peer before removing its entries from Extension rows.
        sqlx::query("SELECT id FROM inkcre.peers WHERE id=$1 FOR KEY SHARE")
            .bind(peer_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO inkcre.extensions(name) VALUES($1) ON CONFLICT(name) DO NOTHING")
            .bind(name)
            .execute(&mut *tx)
            .await?;
        let (_, existing) = locked_installation(&mut tx, name, peer_id)
            .await?
            .ok_or(Error::NotFound("extension"))?;
        let (enabled, schema, expected) = if let Some(Json(entry)) = existing.as_ref() {
            let same =
                entry.distribution.as_deref() == Some(distribution) && entry.version == version;
            if entry.enabled && !same {
                return Err(Error::Conflict(
                    "disable the extension before changing its exact selection".into(),
                ));
            }
            let schema = if same {
                config_schema.or(entry.config_schema.as_ref())
            } else {
                config_schema
            };
            (entry.enabled, schema, Some(json!({})))
        } else {
            (false, config_schema, None)
        };
        let participation = patch_installation(
            &mut *tx,
            name,
            peer_id,
            Some(json!({
                "distribution": distribution, "version": version, "enabled": enabled,
                "config_schema": schema, "source_repository": null
            })),
            expected,
        )
        .await?
        .ok_or_else(|| Error::Conflict("extension selection changed".into()))?;
        tx.commit().await?;
        Ok(participation)
    }
    /// The host may publish a schema only for the exact selection it resolved.
    pub async fn participation_update_schema(
        &self,
        name: &str,
        peer_id: Uuid,
        distribution: &str,
        version: &str,
        schema: Value,
    ) -> Result<bool> {
        self.participation_update_schema_in_mode(name, peer_id, distribution, version, schema, true)
            .await
    }

    pub(crate) async fn participation_update_schema_in_mode(
        &self,
        name: &str,
        peer_id: Uuid,
        distribution: &str,
        version: &str,
        schema: Value,
        enabled: bool,
    ) -> Result<bool> {
        if !schema.is_object() {
            return Err(Error::InvalidInput(
                "config schema must be an object".into(),
            ));
        }
        Ok(patch_installation(
            self.pool(),
            name,
            peer_id,
            Some(json!({"config_schema": schema})),
            Some(json!({"distribution": distribution, "version": version, "enabled": enabled})),
        )
        .await?
        .is_some())
    }
    pub async fn participation_set_enabled(
        &self,
        name: &str,
        peer_id: Uuid,
        enabled: bool,
    ) -> Result<Participation> {
        let mut tx = self.pool().begin().await?;
        lock(&mut tx, name).await?;
        let (config, existing) = locked_installation(&mut tx, name, peer_id)
            .await?
            .ok_or(Error::NotFound("extension participation"))?;
        let Json(existing) = existing.ok_or(Error::NotFound("extension participation"))?;
        if enabled {
            if existing.distribution.is_none() {
                return Err(Error::Conflict(
                    "resolve an exact distribution before enabling".into(),
                ));
            }
            if let Some(schema) = existing.config_schema.as_ref() {
                crate::models::validate_json(schema, &config)?;
            }
        }
        let row = patch_installation(
            &mut *tx,
            name,
            peer_id,
            Some(json!({"enabled": enabled})),
            Some(json!({})),
        )
        .await?
        .ok_or_else(|| Error::Conflict("extension selection changed".into()))?;
        tx.commit().await?;
        Ok(row)
    }
    /// Unselect is Peer-local and preserves shared identity, config, and producer state.
    pub async fn participation_delete(&self, name: &str, peer_id: Uuid) -> Result<bool> {
        let mut tx = self.pool().begin().await?;
        lock(&mut tx, name).await?;
        let deleted = if let Some((_, Some(Json(entry)))) =
            locked_installation(&mut tx, name, peer_id).await?
        {
            if entry.enabled {
                return Err(Error::Conflict(
                    "disable the extension before unselecting".into(),
                ));
            }
            patch_installation(
                &mut *tx,
                name,
                peer_id,
                None,
                Some(json!({"enabled": false})),
            )
            .await?
            .is_some()
        } else {
            false
        };
        tx.commit().await?;
        Ok(deleted)
    }
}
