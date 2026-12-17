//! API key store: mint, list, revoke, and verify `oat_` tokens.
//!
//! Only the Argon2 hash and an indexed lookup prefix are persisted. Verification
//! looks up candidates by prefix, then constant-time-verifies the hash — so a
//! leaked database never yields usable tokens.
//!
//! Queries use the `query_as!` / `query!` macros, so column names and types are
//! checked against the schema at compile time. Timestamps are written by the
//! database (`DEFAULT NOW()`, `SET … = NOW()`) and read back with `as "col: Ts"`
//! — the session store forces sqlx's `time` feature on, so without the
//! annotation the macros would map `TIMESTAMPTZ` to `time::OffsetDateTime`.

use uuid::Uuid;

use crate::models::AppError;
use crate::models::api_key::ApiKeyEntity;
use crate::server::db::Database;

/// Timestamp type for `TIMESTAMPTZ` columns — see the module docs.
type Ts = chrono::DateTime<chrono::Utc>;

pub async fn create(
    db: &Database,
    user_id: Uuid,
    org: i64,
    name: &str,
) -> Result<(String, ApiKeyEntity), AppError> {
    let (token, mut keys) = issue(db, user_id, &[org], name, None).await?;
    Ok((token, keys.pop().ok_or(AppError::Unauthorized)?))
}

/// One secret, one independent grant per organization. Re-check the selected
/// memberships here too, since they may change between consent and redemption.
pub async fn issue(
    db: &Database,
    user_id: Uuid,
    orgs: &[i64],
    name: &str,
    client_id: Option<&str>,
) -> Result<(String, Vec<ApiKeyEntity>), AppError> {
    let token = crypto::generate_api_key()
        .map_err(|e| AppError::Internal(format!("token generation failed: {e}")))?;
    let prefix = crypto::api_key_prefix(&token)
        .ok_or_else(|| AppError::Internal("generated token has no valid prefix".to_string()))?;
    let hash = crypto::hash_secret(&token)
        .map_err(|e| AppError::Internal(format!("hashing failed: {e}")))?;

    let keys = sqlx::query_as!(
        ApiKeyEntity,
        r#"INSERT INTO api_keys (org_id, user_id, name, prefix, hash, client_id)
           SELECT org_id, user_id, $3, $4, $5, $6 FROM organization_members
           WHERE user_id = $1 AND org_id = ANY($2) FOR SHARE
           RETURNING id, org_id, user_id, name, prefix, hash, client_id,
                     created_at as "created_at: Ts", last_used_at as "last_used_at: Ts",
                     revoked_at as "revoked_at: Ts""#,
        user_id,
        orgs,
        name.trim(),
        prefix,
        hash,
        client_id
    )
    .fetch_all(&db.pool)
    .await?;
    if keys.is_empty() {
        return Err(AppError::Unauthorized);
    }
    Ok((token, keys))
}

/// Copy only a live, owner-created key. The unique partial index makes
/// simultaneous additions from different source organizations idempotent.
pub async fn extend(
    db: &Database,
    user: Uuid,
    from: i64,
    to: i64,
    key: Uuid,
) -> Result<(), AppError> {
    let added = sqlx::query!(
        "INSERT INTO api_keys (org_id, user_id, name, prefix, hash)
         SELECT dest.org_id, k.user_id, k.name, k.prefix, k.hash
         FROM api_keys k
         JOIN organization_members src ON src.org_id = k.org_id AND src.user_id = k.user_id
         JOIN organization_members dest ON dest.org_id = $4 AND dest.user_id = k.user_id
         WHERE k.id = $1 AND k.user_id = $2 AND k.org_id = $3
           AND k.client_id IS NULL AND k.revoked_at IS NULL
         FOR UPDATE OF k FOR SHARE OF src, dest
         ON CONFLICT DO NOTHING",
        key,
        user,
        from,
        to
    )
    .execute(&db.pool)
    .await?;
    if added.rows_affected() == 0 {
        return Err(AppError::Validation(
            "Key unavailable or already added.".into(),
        ));
    }
    Ok(())
}

/// List active keys in the organization (admins see all, members their own), newest first.
pub async fn list(db: &Database, user_id: Uuid, org: i64) -> Result<Vec<ApiKeyEntity>, AppError> {
    let rows = sqlx::query_as!(
        ApiKeyEntity,
        r#"SELECT k.id, k.org_id, k.user_id, name, prefix, hash, client_id,
                  created_at as "created_at: Ts",
                  last_used_at as "last_used_at: Ts",
                  revoked_at as "revoked_at: Ts"
           FROM api_keys k JOIN organization_members m ON m.org_id = k.org_id
           WHERE m.user_id = $1 AND k.org_id = $2 AND (k.user_id = $1 OR m.role IN ('owner','admin'))
             AND revoked_at IS NULL ORDER BY created_at DESC"#,
        user_id, org
    )
    .fetch_all(&db.pool)
    .await?;
    Ok(rows)
}

/// Only the creator may see a key's other active grants, even if an admin
/// can revoke the grant here.
pub async fn also_reaches(
    db: &Database,
    user: Uuid,
    org: i64,
) -> Result<Vec<(Uuid, i64)>, AppError> {
    let rows = sqlx::query!(
        "SELECT k.id, other.org_id FROM api_keys k
         JOIN api_keys other ON other.prefix=k.prefix AND other.hash=k.hash
           AND other.user_id=k.user_id AND other.org_id<>k.org_id
         JOIN organization_members m ON m.org_id=other.org_id AND m.user_id=k.user_id
         WHERE k.org_id=$1 AND k.user_id=$2 AND k.revoked_at IS NULL AND other.revoked_at IS NULL",
        org,
        user
    )
    .fetch_all(&db.pool)
    .await?;
    Ok(rows.into_iter().map(|row| (row.id, row.org_id)).collect())
}

/// Revoke an owned key or one administered here. Returns `true` if a matching active key was revoked.
pub async fn revoke(
    db: &Database,
    user_id: Uuid,
    org: i64,
    key_id: Uuid,
) -> Result<bool, AppError> {
    let res = sqlx::query!(
        "UPDATE api_keys SET revoked_at = NOW() \
         FROM organization_members m WHERE api_keys.id = $1 AND api_keys.org_id = $3
           AND m.org_id = $3 AND m.user_id = $2 AND (api_keys.user_id = $2 OR m.role IN ('owner','admin'))
           AND revoked_at IS NULL",
        key_id,
        user_id, org
    )
    .execute(&db.pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

/// Verify each distinct salted hash at most once, even with many grants.
pub async fn verify(db: &Database, token: &str) -> Result<Vec<ApiKeyEntity>, AppError> {
    let Some(prefix) = crypto::api_key_prefix(token) else {
        return Ok(Vec::new());
    };
    let rows = sqlx::query_as!(
        ApiKeyEntity,
        r#"SELECT id, org_id, client_id, user_id, name, prefix, hash,
                  created_at as "created_at: Ts",
                  last_used_at as "last_used_at: Ts",
                  revoked_at as "revoked_at: Ts"
           FROM api_keys WHERE prefix = $1 AND revoked_at IS NULL
             AND EXISTS (SELECT 1 FROM organization_members m
                         WHERE m.org_id=api_keys.org_id AND m.user_id=api_keys.user_id)"#,
        prefix
    )
    .fetch_all(&db.pool)
    .await?;

    let hashes: std::collections::HashSet<_> = rows.iter().map(|k| &k.hash).collect();
    let Some(hash) = hashes
        .into_iter()
        .find(|hash| crypto::verify_secret(hash, token))
        .cloned()
    else {
        return Ok(Vec::new());
    };
    let keys: Vec<_> = rows.into_iter().filter(|k| k.hash == hash).collect();
    let ids: Vec<_> = keys.iter().map(|k| k.id).collect();
    // At most one stamp a minute per key: every write is a synchronous-replication round trip
    // under the row lock, and a burst of parallel requests with one key used to queue behind it
    // for seconds (5.6 s on 2026-12-17).
    if let Err(e) = sqlx::query!(
        "UPDATE api_keys SET last_used_at = NOW() WHERE id = ANY($1)
           AND (last_used_at IS NULL OR last_used_at < NOW() - INTERVAL '1 minute')",
        &ids
    )
    .execute(&db.pool)
    .await
    {
        tracing::warn!("failed to update api key last_used_at: {e}");
    }
    Ok(keys)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::test_support::seed_user;
    use sqlx::PgPool;

    async fn personal(db: &Database, user: Uuid) -> i64 {
        crate::server::org::memberships(db, user).await.unwrap()[0].id
    }

    #[sqlx::test]
    async fn mints_a_token_whose_prefix_is_stored_but_whose_secret_is_not(pool: PgPool) {
        let db = Database::from_pool(pool);
        let user = seed_user(&db, "mint").await;

        let (token, entity) = create(&db, user, personal(&db, user).await, "CLI")
            .await
            .unwrap();

        assert!(
            token.starts_with("oat_"),
            "token should carry the scheme prefix"
        );
        assert_eq!(entity.prefix, crypto::api_key_prefix(&token).unwrap());
        // The whole point of the scheme: a database leak must not yield tokens.
        assert!(
            !entity.hash.contains(&token),
            "the raw token must never be stored"
        );
        assert_ne!(entity.hash, token);
        assert!(
            entity.created_at.timestamp() > 0,
            "created_at comes from the DB default"
        );
    }

    #[sqlx::test]
    async fn verify_matches_the_right_key_and_stamps_usage(pool: PgPool) {
        let db = Database::from_pool(pool);
        let user = seed_user(&db, "verify").await;
        let (token, entity) = create(&db, user, personal(&db, user).await, "CLI")
            .await
            .unwrap();

        assert!(
            entity.last_used_at.is_none(),
            "a fresh key has never been used"
        );

        let found = verify(&db, &token)
            .await
            .unwrap()
            .pop()
            .expect("token should verify");
        assert_eq!(found.id, entity.id);

        // The stamp is written after the match, so re-read to observe it.
        let stamped = verify(&db, &token).await.unwrap().pop().unwrap();
        assert!(
            stamped.last_used_at.is_some(),
            "verify should stamp last_used_at"
        );
    }

    #[sqlx::test]
    async fn verify_restamps_usage_at_most_once_a_minute(pool: PgPool) {
        let db = Database::from_pool(pool);
        let user = seed_user(&db, "throttle").await;
        let (token, entity) = create(&db, user, personal(&db, user).await, "CLI")
            .await
            .unwrap();
        let stamp = |age_secs: f64| {
            sqlx::query(
                "UPDATE api_keys SET last_used_at = NOW() - make_interval(secs => $2) WHERE id = $1",
            )
            .bind(entity.id)
            .bind(age_secs)
            .execute(&db.pool)
        };
        let age_secs = || {
            sqlx::query_scalar::<_, f64>(
                "SELECT EXTRACT(EPOCH FROM NOW() - last_used_at)::float8 FROM api_keys WHERE id = $1",
            )
            .bind(entity.id)
            .fetch_one(&db.pool)
        };

        stamp(30.0).await.unwrap();
        verify(&db, &token).await.unwrap();
        assert!(
            age_secs().await.unwrap() >= 29.0,
            "a recent stamp is left alone"
        );

        stamp(120.0).await.unwrap();
        verify(&db, &token).await.unwrap();
        assert!(age_secs().await.unwrap() < 5.0, "an old stamp is refreshed");
    }

    #[sqlx::test]
    async fn verify_rejects_unknown_and_malformed_tokens(pool: PgPool) {
        let db = Database::from_pool(pool);
        let user = seed_user(&db, "reject").await;
        let (token, _) = create(&db, user, personal(&db, user).await, "CLI")
            .await
            .unwrap();

        assert!(verify(&db, "not-an-oat-token").await.unwrap().is_empty());
        assert!(
            verify(&db, "oat_completelyBogusValue")
                .await
                .unwrap()
                .is_empty()
        );

        // Same prefix, wrong secret: the prefix narrows the search, the Argon2
        // hash is what actually authenticates. Swapping the tail must fail.
        let forged = format!("{}tampered", &token[..16]);
        assert!(verify(&db, &forged).await.unwrap().is_empty());
    }

    #[sqlx::test]
    async fn revoked_keys_stop_verifying_and_stop_listing(pool: PgPool) {
        let db = Database::from_pool(pool);
        let user = seed_user(&db, "revoke").await;
        let (token, entity) = create(&db, user, personal(&db, user).await, "CLI")
            .await
            .unwrap();

        assert!(revoke(&db, user, entity.org_id, entity.id).await.unwrap());
        assert!(
            verify(&db, &token).await.unwrap().is_empty(),
            "revoked key must not authenticate"
        );
        assert!(
            list(&db, user, personal(&db, user).await)
                .await
                .unwrap()
                .is_empty()
        );

        // Revoking again changes nothing, so it reports no rows affected.
        assert!(!revoke(&db, user, entity.org_id, entity.id).await.unwrap());
    }

    #[sqlx::test]
    async fn a_user_cannot_revoke_another_users_key(pool: PgPool) {
        let db = Database::from_pool(pool);
        let owner = seed_user(&db, "owner").await;
        let attacker = seed_user(&db, "attacker").await;
        let (token, entity) = create(&db, owner, personal(&db, owner).await, "CLI")
            .await
            .unwrap();

        assert!(
            !revoke(&db, attacker, entity.org_id, entity.id)
                .await
                .unwrap(),
            "ownership must be enforced"
        );
        assert!(
            !verify(&db, &token).await.unwrap().is_empty(),
            "the key must still work"
        );
    }

    #[sqlx::test]
    async fn list_is_scoped_to_its_owner_and_newest_first(pool: PgPool) {
        let db = Database::from_pool(pool);
        let a = seed_user(&db, "list-a").await;
        let b = seed_user(&db, "list-b").await;

        create(&db, a, personal(&db, a).await, "first")
            .await
            .unwrap();
        create(&db, a, personal(&db, a).await, "second")
            .await
            .unwrap();
        create(&db, b, personal(&db, b).await, "other user's key")
            .await
            .unwrap();

        let keys = list(&db, a, personal(&db, a).await).await.unwrap();
        assert_eq!(keys.len(), 2, "must not leak another user's keys");
        assert_eq!(keys[0].name, "second", "newest first");
        assert!(keys.iter().all(|k| k.user_id == a));
    }
}
