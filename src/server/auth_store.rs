use uuid::Uuid;

use crate::models::user::UserEntity;
use crate::server::state::AppState;
use crate::server::user;
use auth::locale::Locale;
use auth::types::{AuthTosAcceptance, AuthUser, NewAuthUser};
use auth::{AuthEmailSender, AuthError, AuthResult, AuthUserStore};

const INVITE_SIGNUPS_PER_HOUR: i32 = 30;

// Auth asks before sending an OTP and again at verification. Neither check
// spends a slot. At creation the lock keeps a qualifying link live until commit.
async fn registration_invite(db: &mut sqlx::PgConnection, email: &str) -> AuthResult<bool> {
    sqlx::query_scalar!(
        "SELECT i.id FROM organization_invites i JOIN users sender ON sender.id=i.invited_by
         WHERE i.email=$1 AND i.expires_at>statement_timestamp() AND NOT sender.joined_via_invite
           AND (SELECT coalesce(sum(count),0) FROM rate_limits WHERE key='invite-signup'
                AND window_start > statement_timestamp() - interval '1 hour') < $2::int
         LIMIT 1 FOR SHARE OF i",
        email,
        INVITE_SIGNUPS_PER_HOUR,
    )
    .fetch_optional(db)
    .await
    .map(|row| row.is_some())
    .map_err(auth_db_error)
}

fn auth_db_error(error: sqlx::Error) -> AuthError {
    AuthError::ServerStateError(format!("DB error: {error}"))
}

/// Implements `AuthUserStore` by reading/writing to PostgreSQL.
pub struct AppAuthUserStore {
    state: AppState,
}

impl AppAuthUserStore {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }

    /// Re-read the user that won a concurrent-creation race.
    ///
    /// Matches the lookup order in `lookup_or_create_user`: by `sub` first, then
    /// by `email` (the IdP-migration case, where the winner may hold a different
    /// subject for the same address).
    async fn adopt_existing(&self, user: &NewAuthUser) -> AuthResult<AuthUser> {
        let db_err = |e| AuthError::ServerStateError(format!("DB error: {e}"));

        if let Some(existing) = user::find_by_sub(&self.state.db, &user.sub)
            .await
            .map_err(db_err)?
        {
            return Ok(user_entity_to_auth_user(existing));
        }

        if let Some(existing) = user::find_by_email(&self.state.db, &user.email)
            .await
            .map_err(db_err)?
        {
            return Ok(user_entity_to_auth_user(existing));
        }

        // The insert was rejected for a uniqueness reason we can't attribute —
        // don't paper over it.
        Err(AuthError::ServerStateError(
            "user creation conflicted but no matching user was found".to_string(),
        ))
    }
}

#[async_trait::async_trait]
impl AuthUserStore for AppAuthUserStore {
    async fn get_user_by_sub(&self, sub: &str) -> AuthResult<Option<AuthUser>> {
        let user = user::find_by_sub(&self.state.db, sub)
            .await
            .map_err(|e| AuthError::ServerStateError(format!("DB error: {e}")))?;

        Ok(user.map(user_entity_to_auth_user))
    }

    /// Required by the local flow: the passkey-autofill path has a credential row and no email.
    async fn get_user_by_id(&self, id: &str) -> AuthResult<Option<AuthUser>> {
        let Ok(id) = Uuid::parse_str(id) else {
            return Ok(None);
        };
        let user = user::find_by_id(&self.state.db, id)
            .await
            .map_err(|e| AuthError::ServerStateError(format!("DB error: {e}")))?;

        Ok(user.map(user_entity_to_auth_user))
    }

    async fn get_user_by_email(&self, email: &str) -> AuthResult<Option<AuthUser>> {
        let user = user::find_by_email(&self.state.db, email)
            .await
            .map_err(|e| AuthError::ServerStateError(format!("DB error: {e}")))?;

        Ok(user.map(user_entity_to_auth_user))
    }

    async fn create_user(&self, user: NewAuthUser) -> AuthResult<AuthUser> {
        let id = Uuid::new_v4();
        let email = user.email.trim().to_lowercase();
        let config = &self.state.config;
        // An operator or allowlisted account can register independently, even
        // if someone invited that address before its first sign-in.
        let emails = &config.allowed_registration_emails;
        let domains = &config.allowed_registration_domains;
        let domain = email.rsplit_once('@').map(|(_, domain)| domain);
        let mut tx = self.state.db.pool.begin().await.map_err(auth_db_error)?;
        // The singleton insert serializes competing first signups, including
        // allowlisted accounts. A failed registration rolls it back too.
        let signup = sqlx::query!(
            "INSERT INTO instance_bootstrap (id) SELECT 1 WHERE NOT EXISTS (SELECT FROM users)
             ON CONFLICT DO NOTHING"
        )
        .execute(&mut *tx)
        .await
        .map_err(auth_db_error)?;
        let operator = signup.rows_affected() == 1 && config.admin_email.is_none();
        let bootstrap = operator && emails.is_empty() && domains.is_empty();
        let needs_invite = !bootstrap
            && config.admin_email.as_ref() != Some(&email)
            && !emails.contains(&email)
            && !domains.iter().any(|d| Some(d.as_str()) == domain);

        // created_at / updated_at come from the column defaults, so the database
        // clock stays authoritative (see server::user for the same reasoning).
        let row = sqlx::query!(
            r#"INSERT INTO users (id, sub, email, joined_via_invite) VALUES ($1, $2, $3, $4)
               RETURNING created_at as "created_at: chrono::DateTime<chrono::Utc>",
                         updated_at as "updated_at: chrono::DateTime<chrono::Utc>""#,
            id,
            user.sub,
            user.email,
            needs_invite,
        )
        .fetch_one(&mut *tx)
        .await;

        let row = match row {
            Ok(row) => row,
            // `lookup_or_create_user` checks for an existing user before calling
            // us, but two concurrent first-time logins for the same account can
            // both pass that check and both insert. The unique constraints on
            // `sub` and `email` mean exactly one wins. The loser's user does now
            // exist, so adopt it rather than failing an otherwise valid login.
            Err(sqlx::Error::Database(ref e)) if e.is_unique_violation() => {
                tracing::info!("concurrent user creation lost the race; adopting existing row");
                tx.rollback().await.map_err(auth_db_error)?;
                return self.adopt_existing(&user).await;
            }
            Err(e) => {
                return Err(AuthError::ServerStateError(format!("DB insert error: {e}")));
            }
        };

        // Only the winner of the unique insert spends quota. Never commit
        // an invite-only signup if the invitation changed during verification.
        if needs_invite
            && (!registration_invite(&mut tx, &email).await?
                || !super::rate_limit::check_n(
                    &mut tx,
                    "invite-signup",
                    INVITE_SIGNUPS_PER_HOUR,
                    1,
                )
                .await
                .map_err(auth_db_error)?)
        {
            return Err(AuthError::Unauthorized(
                "Invitation registration unavailable".into(),
            ));
        }
        if operator {
            super::org::claim_instance(&mut tx, id)
                .await
                .map_err(auth_db_error)?;
        }
        tx.commit().await.map_err(auth_db_error)?;

        let entity = UserEntity {
            id,
            sub: user.sub,
            email: user.email,
            name: None,
            avatar_url: None,
            subscription: None,
            // A user created just now has accepted nothing yet.
            tos_version: None,
            tos_accepted_at: None,
            created_at: row.created_at,
            updated_at: row.updated_at,
        };

        Ok(user_entity_to_auth_user(entity))
    }

    async fn update_user_sub(&self, user_id: &str, new_sub: &str) -> AuthResult<()> {
        let id = Uuid::parse_str(user_id)
            .map_err(|e| AuthError::ServerStateError(format!("Invalid user ID: {e}")))?;

        sqlx::query!(
            "UPDATE users SET sub = $1, updated_at = NOW() WHERE id = $2",
            new_sub,
            id
        )
        .execute(&self.state.db.pool)
        .await
        .map_err(|e| AuthError::ServerStateError(format!("DB update error: {e}")))?;

        Ok(())
    }

    async fn create_personal_organization(&self, user_id: &str, _email: &str) -> AuthResult<()> {
        let id =
            Uuid::parse_str(user_id).map_err(|e| AuthError::ServerStateError(e.to_string()))?;
        super::org::personal(&self.state.db, id)
            .await
            .map_err(|e| AuthError::ServerStateError(e.to_string()))
    }

    /// Records which terms version the user accepted, and when — what oxidt-auth reads back on
    /// the next login to decide whether to ask again.
    async fn update_tos_acceptance(&self, user_id: &str, tos: AuthTosAcceptance) -> AuthResult<()> {
        let id = Uuid::parse_str(user_id)
            .map_err(|e| AuthError::ServerStateError(format!("Invalid user id: {e}")))?;

        sqlx::query!(
            r#"UPDATE users
                  SET tos_version = $1,
                      tos_accepted_at = CASE WHEN $2::bool THEN NOW() END,
                      updated_at = NOW()
                WHERE id = $3"#,
            tos.latest_version,
            tos.accepted,
            id
        )
        .execute(&self.state.db.pool)
        .await
        .map_err(|e| AuthError::ServerStateError(format!("DB update error: {e}")))?;

        Ok(())
    }

    async fn determine_post_login_redirect(
        &self,
        _user_id: &str,
        default_url: &str,
    ) -> AuthResult<String> {
        Ok(default_url.to_string())
    }

    /// The one credential thermite owns itself: `THERMITE_ADMIN_EMAIL` + `THERMITE_ADMIN_PASSWORD`,
    /// hashed once at boot and never stored anywhere. oxidt-auth treats a `true` here as
    /// authorization by itself, so this must answer for exactly that one address.
    ///
    /// The comparison runs against a dummy hash when the address is not the admin's: an Argon2
    /// verification takes long enough that skipping it would tell an attacker which address the
    /// operator configured.
    async fn verify_password(&self, email: &str, password: &str) -> AuthResult<bool> {
        let secrets = &self.state.secrets;
        let Some(admin_hash) = secrets.admin_password_hash.as_deref() else {
            return Ok(false);
        };
        let is_admin = self
            .state
            .config
            .admin_email
            .as_deref()
            .is_some_and(|configured| configured.eq_ignore_ascii_case(email));

        let hash = if is_admin {
            admin_hash
        } else {
            &secrets.dummy_password_hash
        };

        Ok(crypto::verify_secret(hash, password) && is_admin)
    }

    async fn is_invited(&self, email: &str) -> AuthResult<bool> {
        let mut conn = self.state.db.pool.acquire().await.map_err(auth_db_error)?;
        registration_invite(&mut conn, &email.trim().to_lowercase()).await
    }

    async fn has_any_users(&self) -> AuthResult<bool> {
        // oxidt-auth uses this only to decide whether to offer first-run OTP.
        if self.state.config.admin_email.is_some() {
            return Ok(true);
        }
        sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT FROM users) OR EXISTS(SELECT FROM instance_bootstrap) AS "exists!""#
        )
        .fetch_one(&self.state.db.pool)
        .await
        .map_err(auth_db_error)
    }
}

/// Implements `AuthEmailSender` using the smtp crate.
///
/// Built only when SMTP is configured: without it there is no emailed code to offer, and
/// oxidt-auth's `AuthState` takes the sender as an `Option` for exactly that case.
pub struct AppEmailSender {
    config: crate::server::config::SmtpConfig,
    user: secrecy::SecretString,
    password: secrecy::SecretString,
}

impl AppEmailSender {
    /// `None` when the deployment has no `SMTP_HOST`.
    pub fn new(state: &AppState) -> Option<Self> {
        Some(Self {
            config: state.config.smtp.clone()?,
            user: state.secrets.smtp_user.clone(),
            password: state.secrets.smtp_password.clone(),
        })
    }
}

#[async_trait::async_trait]
impl AuthEmailSender for AppEmailSender {
    async fn send_verification_code(
        &self,
        to_email: &str,
        code: &str,
        expires_in_minutes: u32,
    ) -> AuthResult<()> {
        self.send_verification_code_localized(to_email, code, expires_in_minutes, Locale::En)
            .await
    }

    async fn send_verification_code_localized(
        &self,
        to_email: &str,
        code: &str,
        expires_in_minutes: u32,
        locale: Locale,
    ) -> AuthResult<()> {
        let (subject, body) = super::email::sign_in(code, expires_in_minutes, locale);
        self.send(to_email, subject, body).await
    }
}

impl AppEmailSender {
    pub async fn send(&self, to_email: &str, subject: &str, body: String) -> AuthResult<()> {
        let smtp_config = smtp::SmtpConfig {
            from: self.config.from.clone(),
            host: self.config.host.clone(),
            port: self.config.port,
            user: self.user.clone(),
            password: self.password.clone(),
            security: self.config.security,
        };

        let client = smtp::AsyncSmtpClientImpl::new(smtp_config).map_err(|e| {
            AuthError::ServerStateError(format!("Failed to create SMTP client: {e}"))
        })?;

        let to_mailbox: smtp::Mailbox = to_email
            .parse()
            .map_err(|e| AuthError::BadRequest(format!("Invalid email: {e}")))?;

        let email = smtp::Email::builder(to_mailbox)
            .subject(subject)
            .body(body)
            .build();

        smtp::AsyncSmtpClient::send_email(&client, email)
            .await
            .map_err(|e| AuthError::ServerStateError(format!("Failed to send email: {e}")))?;

        Ok(())
    }
}

fn user_entity_to_auth_user(entity: UserEntity) -> AuthUser {
    AuthUser {
        id: entity.id.to_string(),
        sub: entity.sub,
        email: entity.email,
        display_name: entity.name,
        tos_acceptance: entity.tos_version.map(|latest_version| AuthTosAcceptance {
            latest_version,
            accepted: entity.tos_accepted_at.is_some(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::db::Database;
    use crate::server::test_support::{seed_user, test_state};
    use sqlx::PgPool;
    use std::sync::Arc;

    fn new_user(n: &str) -> NewAuthUser {
        NewAuthUser {
            sub: format!("sub-{n}"),
            email: format!("{n}@example.test"),
        }
    }

    #[sqlx::test]
    async fn creates_a_user_with_database_assigned_timestamps(pool: PgPool) {
        let store = AppAuthUserStore::new(test_state(Database::from_pool(pool)));

        let created = store.create_user(new_user("fresh")).await.unwrap();
        assert_eq!(created.email, "fresh@example.test");
        assert_eq!(created.sub, "sub-fresh");
        assert!(
            Uuid::parse_str(&created.id).is_ok(),
            "the id handed to callers must be a parseable UUID"
        );

        let found = store.get_user_by_sub("sub-fresh").await.unwrap().unwrap();
        assert_eq!(found.id, created.id);
    }

    /// The acceptance has to survive to the next login, or the question comes back every time.
    #[sqlx::test]
    async fn remembers_which_terms_a_user_accepted(pool: PgPool) {
        let store = AppAuthUserStore::new(test_state(Database::from_pool(pool)));
        let created = store.create_user(new_user("tos")).await.unwrap();
        assert!(created.tos_acceptance.is_none(), "nothing accepted yet");

        let accepted = AuthTosAcceptance {
            latest_version: "1.0".into(),
            accepted: true,
        };
        store
            .update_tos_acceptance(&created.id, accepted.clone())
            .await
            .unwrap();

        let found = store.get_user_by_sub("sub-tos").await.unwrap().unwrap();
        assert_eq!(found.tos_acceptance, Some(accepted));
    }

    #[sqlx::test]
    async fn lookups_miss_cleanly(pool: PgPool) {
        let store = AppAuthUserStore::new(test_state(Database::from_pool(pool)));
        assert!(store.get_user_by_sub("nobody").await.unwrap().is_none());
        assert!(
            store
                .get_user_by_email("nobody@example.test")
                .await
                .unwrap()
                .is_none()
        );
    }

    #[sqlx::test]
    async fn rebinds_a_user_to_a_new_subject(pool: PgPool) {
        // The IdP-migration path: same person, new OIDC subject.
        let db = Database::from_pool(pool);
        let id = seed_user(&db, "migrating").await;
        let store = AppAuthUserStore::new(test_state(db));

        store
            .update_user_sub(&id.to_string(), "sub-new")
            .await
            .unwrap();

        assert!(
            store
                .get_user_by_sub("sub-migrating")
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            store.get_user_by_sub("sub-new").await.unwrap().unwrap().id,
            id.to_string()
        );
    }

    #[sqlx::test]
    async fn only_one_distinct_first_signup_can_bootstrap(pool: PgPool) {
        let store = AppAuthUserStore::new(test_state(Database::from_pool(pool.clone())));
        let (a, b) = tokio::join!(
            store.create_user(new_user("alice")),
            store.create_user(new_user("bob"))
        );
        assert!(matches!(
            (a, b),
            (Ok(_), Err(AuthError::Unauthorized(_))) | (Err(AuthError::Unauthorized(_)), Ok(_))
        ));
        let rows: Vec<bool> = sqlx::query_scalar("SELECT joined_via_invite FROM users")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(rows, [false]);
        let owners: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM organization_members WHERE org_id=1 AND role='owner'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(owners, 1);
    }

    #[sqlx::test]
    async fn only_the_first_allowed_signup_can_claim_instance_without_an_admin(pool: PgPool) {
        let mut state = test_state(Database::from_pool(pool.clone()));
        state
            .config
            .allowed_registration_domains
            .push("example.test".into());
        let store = AppAuthUserStore::new(state);
        assert!(
            store
                .create_user(NewAuthUser {
                    sub: "outside".into(),
                    email: "outside@other.test".into()
                })
                .await
                .is_err()
        );
        let first = store.create_user(new_user("alice")).await.unwrap();
        let owner: Uuid = sqlx::query_scalar(
            "SELECT user_id FROM organization_members WHERE org_id=1 AND role='owner'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(owner.to_string(), first.id);
        sqlx::query("DELETE FROM users")
            .execute(&pool)
            .await
            .unwrap();
        store.create_user(new_user("bob")).await.unwrap();
        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM organization_members WHERE org_id=1")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(count, 0);
    }

    #[sqlx::test]
    async fn configured_admin_closes_first_signup_even_before_login(pool: PgPool) {
        let mut state = test_state(Database::from_pool(pool));
        state.config.admin_email = Some("operator@example.test".into());
        let store = AppAuthUserStore::new(state);
        assert!(store.has_any_users().await.unwrap());
        assert!(matches!(
            store.create_user(new_user("stranger")).await,
            Err(AuthError::Unauthorized(_))
        ));
    }

    #[sqlx::test]
    async fn concurrent_first_time_logins_all_succeed_and_create_one_user(pool: PgPool) {
        // Two first-time logins for the same account can both pass the
        // "does this user exist?" check and both try to insert. Exactly one wins
        // the unique constraint; the losers must adopt the winner's row rather
        // than failing an otherwise valid login.
        let db = Database::from_pool(pool.clone());
        let store = Arc::new(AppAuthUserStore::new(test_state(db)));

        let mut set = tokio::task::JoinSet::new();
        for _ in 0..12 {
            let store = store.clone();
            set.spawn(async move { store.create_user(new_user("racer")).await });
        }

        let mut ids = Vec::new();
        while let Some(res) = set.join_next().await {
            let user = res.unwrap().expect("a login race must not fail the login");
            ids.push(user.id);
        }

        assert_eq!(ids.len(), 12, "every concurrent login should succeed");
        let first = &ids[0];
        assert!(
            ids.iter().all(|id| id == first),
            "all must agree on one user id"
        );

        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM users")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 1, "exactly one row may exist");
    }

    #[sqlx::test]
    async fn has_any_users_reflects_the_table(pool: PgPool) {
        // Drives the first-run-bootstrap decision in the registration gate.
        let db = Database::from_pool(pool.clone());
        let store = AppAuthUserStore::new(test_state(Database::from_pool(pool.clone())));

        assert!(
            !store.has_any_users().await.unwrap(),
            "an empty users table must report no users so first-run registration is allowed"
        );

        seed_user(&db, "someone").await;

        assert!(
            store.has_any_users().await.unwrap(),
            "once a user exists, registration must close"
        );
    }

    /// The whole of local sign-in's authorization: the operator's own credential, matched
    /// against nothing in the database.
    #[sqlx::test]
    async fn the_admin_credential_admits_only_that_address(pool: PgPool) {
        let mut state = test_state(Database::from_pool(pool));
        state.config.admin_email = Some("admin@example.test".to_string());
        state.secrets.admin_password_hash = Some(crypto::hash_secret("hunter2").unwrap());
        state.secrets.dummy_password_hash = crypto::hash_secret("something-else").unwrap();
        let store = AppAuthUserStore::new(state);

        assert!(
            store
                .verify_password("admin@example.test", "hunter2")
                .await
                .unwrap()
        );
        assert!(
            !store
                .verify_password("admin@example.test", "wrong")
                .await
                .unwrap()
        );
        // An unknown address must not pass, even carrying the admin's password.
        assert!(
            !store
                .verify_password("someone@example.test", "hunter2")
                .await
                .unwrap()
        );
    }

    /// With no credential configured there is no password step at all, and the store must not
    /// accept the empty one it would otherwise compare against.
    #[sqlx::test]
    async fn no_configured_credential_means_no_password_login(pool: PgPool) {
        let store = AppAuthUserStore::new(test_state(Database::from_pool(pool)));
        assert!(
            !store
                .verify_password("admin@example.test", "")
                .await
                .unwrap()
        );
        assert!(
            !store
                .verify_password("admin@example.test", "hunter2")
                .await
                .unwrap()
        );
    }

    #[sqlx::test]
    async fn a_race_lost_on_email_adopts_the_existing_user(pool: PgPool) {
        // The winner may hold a different subject for the same address (the
        // IdP-migration case), so adoption falls back to an email lookup.
        let db = Database::from_pool(pool);
        let existing = seed_user(&db, "shared").await;
        let store = AppAuthUserStore::new(test_state(db));

        let adopted = store
            .create_user(NewAuthUser {
                sub: "sub-different".to_string(),
                email: "shared@example.test".to_string(),
            })
            .await
            .expect("must adopt rather than fail");

        assert_eq!(adopted.id, existing.to_string());
    }
}
