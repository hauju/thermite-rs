//! Only organization ids cross into thermite-core. Roles are read from
//! membership on every request, never cached in sessions or keys.
use crate::models::AppError;
use crate::server::db::Database;
use crate::server::rate_limit::check_n;
use thermite_core::api::OrgId;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Membership {
    pub id: i64,
    #[serde(skip)]
    pub user_id: Uuid,
    pub personal: bool,
    pub slug: String,
    pub role: String,
}

impl Membership {
    pub fn label(&self) -> &str {
        if self.personal {
            "Personal"
        } else {
            &self.slug
        }
    }

    pub fn scope(&self) -> OrgId {
        OrgId(self.id)
    }

    pub fn manages(&self) -> bool {
        matches!(self.role.as_str(), "owner" | "admin")
    }

    pub fn require_admin(&self) -> Result<OrgId, AppError> {
        if self.manages() {
            Ok(self.scope())
        } else {
            Err(AppError::Unauthorized)
        }
    }
}

pub async fn memberships(db: &Database, user: Uuid) -> Result<Vec<Membership>, AppError> {
    Ok(sqlx::query_as!(
        Membership,
        r#"SELECT o.id, o.slug, o.personal, m.user_id, m.role
         FROM organizations o
         JOIN organization_members m ON m.org_id = o.id
         WHERE m.user_id = $1 ORDER BY o.id"#,
        user
    )
    .fetch_all(&db.pool)
    .await?)
}

// Only authenticated browser sessions may repair a failed first-login hook.
// A deleted account has no user row and its memberships have cascaded away.
pub async fn session_memberships(db: &Database, user: Uuid) -> Result<Vec<Membership>, AppError> {
    let orgs = memberships(db, user).await?;
    if orgs.iter().any(|o| o.personal) {
        return Ok(orgs);
    }
    if super::user::find_by_id(db, user).await?.is_none() {
        return Ok(Vec::new());
    }
    personal(db, user).await?;
    memberships(db, user).await
}

// Serialize with team writes and recheck ownership after acquiring the lock.
// The operator may already be a member or admin on an upgraded instance.
pub async fn claim_instance(tx: &mut sqlx::PgConnection, user: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!("SELECT id FROM organizations WHERE id=1 FOR UPDATE")
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query!(
        "INSERT INTO organization_members (org_id, user_id, role)
         SELECT 1, $1, 'owner' WHERE NOT EXISTS (
             SELECT FROM organization_members WHERE org_id=1 AND role='owner'
         ) ON CONFLICT (org_id, user_id) DO UPDATE SET role='owner'",
        user
    )
    .execute(tx)
    .await?;
    Ok(())
}

pub async fn personal(db: &Database, user: Uuid) -> Result<(), AppError> {
    sqlx::query!("SELECT ensure_personal_org($1)", user)
        .execute(&db.pool)
        .await?;
    Ok(())
}

pub fn resolve(orgs: &[Membership], selected: Option<i64>) -> Option<&Membership> {
    orgs.iter()
        .find(|o| Some(o.id) == selected)
        .or_else(|| orgs.iter().find(|o| o.personal))
}

// Creations and incoming transfers for the same owner must see each other.
async fn require_team_slot(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    user: Uuid,
) -> Result<(), AppError> {
    sqlx::query!("SELECT id FROM users WHERE id=$1 FOR UPDATE", user)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let owned = sqlx::query_scalar!(
        r#"SELECT count(*) AS "owned!" FROM organization_members m
           JOIN organizations o ON o.id=m.org_id
           WHERE m.user_id=$1 AND m.role='owner' AND NOT o.personal"#,
        user
    )
    .fetch_one(&mut **tx)
    .await?;
    if owned >= 3 {
        return Err(AppError::LimitExceeded(
            "An account can own up to three teams.".into(),
        ));
    }
    Ok(())
}

pub async fn create(db: &Database, user: Uuid, slug: &str) -> Result<i64, AppError> {
    let slug = slug.trim().to_ascii_lowercase();
    if slug.is_empty()
        || slug.len() > 64
        || !slug
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
    {
        return Err(AppError::Validation(
            "Use 1–64 letters, digits or hyphens.".into(),
        ));
    }
    let mut tx = db.pool.begin().await?;
    require_team_slot(&mut tx, user).await?;
    if !check_n(&mut tx, &format!("org-create:{user}"), 3, 1).await? {
        return Err(AppError::LimitExceeded(
            "Hourly team creation limit reached.".into(),
        ));
    }
    let id = sqlx::query_scalar!(
        "WITH org AS (INSERT INTO organizations (slug) VALUES ($1) RETURNING id)
         INSERT INTO organization_members SELECT id, $2, 'owner' FROM org RETURNING org_id",
        slug,
        user
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(id)
}

pub struct Member {
    pub id: Uuid,
    pub transfer: Option<Uuid>,
    pub email: String,
    pub role: String,
}

pub async fn members(db: &Database, org: &Membership) -> Result<Vec<Member>, AppError> {
    Ok(sqlx::query_as!(
        Member,
        r#"SELECT u.id, u.email, m.role, t.id AS "transfer?" FROM organization_members m
        JOIN users u ON u.id=m.user_id
        LEFT JOIN organization_transfers t ON t.org_id=m.org_id AND t.target=m.user_id
            AND t.expires_at>now() AND $2 IN (t.target, t.proposed_by)
        WHERE m.org_id=$1 ORDER BY u.email"#,
        org.id,
        org.user_id
    )
    .fetch_all(&db.pool)
    .await?)
}

// Serialize team changes on the parent row, then check the actor's current
// role. In particular a former owner cannot finish a second transfer.
async fn team_write<'a>(
    db: &'a Database,
    org: &Membership,
) -> Result<sqlx::Transaction<'a, sqlx::Postgres>, AppError> {
    let mut tx = db.pool.begin().await?;
    sqlx::query!(
        "SELECT id FROM organizations WHERE id=$1 AND NOT personal FOR UPDATE",
        org.id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::Unauthorized)?;
    sqlx::query!(
        "SELECT m.org_id FROM organization_members m
         WHERE m.org_id=$1 AND m.user_id=$2 AND m.role=$3",
        org.id,
        org.user_id,
        org.role
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::Unauthorized)?;
    Ok(tx)
}

#[derive(serde::Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Admin,
    Member,
    Transfer,
    Remove,
}

pub async fn change_member(
    db: &Database,
    org: &Membership,
    target: Uuid,
    action: Action,
) -> Result<(), AppError> {
    let mut tx = team_write(db, org).await?;
    let role = sqlx::query_scalar!(
        "SELECT m.role FROM organization_members m
         WHERE m.org_id=$1 AND m.user_id=$2",
        org.id,
        target
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    let leaving = action == Action::Remove && org.user_id == target;
    let removing_member = action == Action::Remove && role == "member" && org.manages();
    if role == "owner" || !(leaving || removing_member || org.role == "owner") {
        return Err(AppError::Unauthorized);
    }
    match action {
        Action::Remove => {
            sqlx::query!(
                "DELETE FROM organization_members WHERE org_id=$1 AND user_id=$2",
                org.id,
                target
            )
            .execute(&mut *tx)
            .await?;
        }
        Action::Transfer => {
            let proposed = sqlx::query!(
                "INSERT INTO organization_transfers (org_id, proposed_by, target)
                 VALUES ($1,$2,$3) ON CONFLICT (org_id) DO UPDATE
                 SET id=excluded.id, proposed_by=excluded.proposed_by,
                     target=excluded.target, expires_at=excluded.expires_at
                 WHERE organization_transfers.expires_at<=now()",
                org.id,
                org.user_id,
                target
            )
            .execute(&mut *tx)
            .await?;
            if proposed.rows_affected() == 0 {
                return Err(AppError::Conflict(
                    "Cancel the pending transfer first.".into(),
                ));
            }
        }
        Action::Admin | Action::Member => {
            let new_role = if action == Action::Admin {
                "admin"
            } else {
                "member"
            };
            sqlx::query!(
                "UPDATE organization_members SET role=$3 WHERE org_id=$1 AND user_id=$2",
                org.id,
                target,
                new_role
            )
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

#[derive(serde::Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum TransferDecision {
    Accept,
    Decline,
    Cancel,
}

pub async fn decide_transfer(
    db: &Database,
    org: &Membership,
    id: Uuid,
    decision: TransferDecision,
) -> Result<(), AppError> {
    let mut tx = team_write(db, org).await?;
    // Bind the response to this proposal, even if a later one names the same member.
    let proposal = sqlx::query!(
        "DELETE FROM organization_transfers t USING organization_members m
         WHERE t.org_id=$1 AND t.id=$2 AND t.expires_at>statement_timestamp()
           AND m.org_id=t.org_id AND m.user_id=t.proposed_by AND m.role='owner'
         RETURNING t.proposed_by, t.target",
        org.id,
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| AppError::Validation("This transfer is no longer available.".into()))?;
    let actor = match decision {
        TransferDecision::Cancel => proposal.proposed_by,
        TransferDecision::Accept | TransferDecision::Decline => proposal.target,
    };
    if actor != org.user_id {
        return Err(AppError::Unauthorized);
    }
    if decision == TransferDecision::Accept {
        require_team_slot(&mut tx, org.user_id).await?;
        // Demote first for the single-owner index. Both updates and the
        // proposal deletion roll back together on any failure.
        sqlx::query!(
            "UPDATE organization_members SET role='admin' WHERE org_id=$1 AND user_id=$2",
            org.id,
            proposal.proposed_by
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "UPDATE organization_members SET role='owner' WHERE org_id=$1 AND user_id=$2",
            org.id,
            org.user_id
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

pub async fn delete(db: &Database, org: &Membership) -> Result<(), AppError> {
    if org.id == 1 || org.role != "owner" {
        return Err(AppError::Unauthorized);
    }
    let mut tx = team_write(db, org).await?;
    let deleted = sqlx::query!(
        "DELETE FROM organizations WHERE id=$1 AND NOT EXISTS
        (SELECT 1 FROM projects WHERE org_id=$1)",
        org.id
    )
    .execute(&mut *tx)
    .await?;
    if deleted.rows_affected() == 0 {
        return Err(AppError::Validation(
            "Delete the organization's projects first.".into(),
        ));
    }
    tx.commit().await?;
    Ok(())
}

pub struct Invite {
    pub id: Uuid,
    pub email: String,
    pub role: String,
}

pub async fn create_invite(
    db: &Database,
    org: &Membership,
    email: &str,
    role: &str,
) -> Result<String, AppError> {
    org.require_admin()?;
    if !(role == "member" || (org.role == "owner" && role == "admin")) {
        return Err(AppError::Unauthorized);
    }
    let email = email.trim().to_lowercase();
    if email.parse::<smtp::Mailbox>().is_err() || email.contains(['<', '>']) {
        return Err(AppError::Validation("Enter a valid email address.".into()));
    }
    // Count replacements too. Changing teams cannot reset the sender's budget.
    let mut tx = team_write(db, org).await?;
    if !check_n(&mut tx, &format!("invite-user:{}", org.user_id), 10, 1).await?
        || !check_n(&mut tx, &format!("invite-org:{}", org.id), 30, 1).await?
    {
        return Err(AppError::LimitExceeded(
            "Hourly invitation limit reached.".into(),
        ));
    }
    let token =
        crypto::generate_invitation_token().map_err(|e| AppError::Internal(e.to_string()))?;
    // No account lookup. Replacing an invitation invalidates its old link.
    sqlx::query!(
        "INSERT INTO organization_invites(org_id,email,role,hash,invited_by) VALUES ($1,$2,$3,$4,$5)
        ON CONFLICT (org_id,email) DO UPDATE SET id=excluded.id, role=excluded.role,
            hash=excluded.hash, expires_at=excluded.expires_at, invited_by=excluded.invited_by",
        org.id,
        email,
        role,
        crypto::hash_api_key(&token),
        org.user_id
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(token)
}

pub async fn list_invites(db: &Database, org: &Membership) -> Result<Vec<Invite>, AppError> {
    org.require_admin()?;
    Ok(sqlx::query_as!(
        Invite,
        "SELECT id,email,role FROM organization_invites
        WHERE org_id=$1 AND expires_at>now() ORDER BY email",
        org.id
    )
    .fetch_all(&db.pool)
    .await?)
}

pub async fn revoke_invite(db: &Database, org: &Membership, id: Uuid) -> Result<(), AppError> {
    org.require_admin()?;
    let mut tx = team_write(db, org).await?;
    sqlx::query!(
        "DELETE FROM organization_invites WHERE org_id=$1 AND id=$2",
        org.id,
        id
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn accept_invite(db: &Database, user: Uuid, token: &str) -> Result<i64, AppError> {
    // Only the intended account can consume the link. DELETE and INSERT
    // are one statement, so a racing redemption cannot also succeed.
    sqlx::query_scalar!(
        "WITH accepted AS (
        DELETE FROM organization_invites i USING users u, organizations o
        WHERE i.hash=$1 AND i.expires_at>now() AND u.id=$2 AND lower(u.email)=i.email
          AND o.id=i.org_id AND NOT o.personal
        RETURNING i.org_id,i.role)
        INSERT INTO organization_members SELECT org_id,$2,role FROM accepted
        ON CONFLICT DO NOTHING RETURNING org_id",
        crypto::hash_api_key(token),
        user
    )
    .fetch_optional(&db.pool)
    .await?
    .ok_or_else(|| {
        AppError::Validation(
            "Invitation unavailable. Check your account or ask for a new link.".into(),
        )
    })
}

pub async fn invited_org(db: &Database, user: Uuid, token: &str) -> Result<String, AppError> {
    sqlx::query_scalar!(
        "SELECT o.slug FROM organization_invites i JOIN organizations o ON o.id=i.org_id
        JOIN users u ON lower(u.email)=i.email WHERE i.hash=$1 AND u.id=$2 AND i.expires_at>now()",
        crypto::hash_api_key(token),
        user
    )
    .fetch_optional(&db.pool)
    .await?
    .ok_or_else(|| {
        AppError::Validation(
            "Invitation unavailable. Check your account or ask for a new link.".into(),
        )
    })
}
