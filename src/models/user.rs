use serde::{Deserialize, Serialize};

#[cfg(feature = "server")]
use uuid::Uuid;

/// User entity stored in PostgreSQL.
#[cfg(feature = "server")]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserEntity {
    pub id: Uuid,

    /// Stable subject identifier
    pub sub: String,

    /// User email address
    pub email: String,

    /// Display name
    pub name: Option<String>,

    /// Avatar URL
    pub avatar_url: Option<String>,

    /// Current subscription state. No producer since the Polar integration was
    /// removed; the column is retained so it keeps round-tripping.
    #[serde(default)]
    pub subscription: Option<crate::models::subscription::SubscriptionInfo>,

    /// The terms version the user accepted, and when. None until they do; an older version
    /// than oxidt-auth's current one makes it ask again.
    #[serde(default)]
    pub tos_version: Option<String>,
    #[serde(default)]
    pub tos_accepted_at: Option<chrono::DateTime<chrono::Utc>>,

    /// When the user was created
    pub created_at: chrono::DateTime<chrono::Utc>,

    /// When the user was last updated
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

/// The signed-in user, as the pages see it. Mirrors `auth::LoggedInData` without the id token.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoggedInData {
    pub org: crate::server::org::Membership,
    pub orgs: Vec<crate::server::org::Membership>,
    pub id: String,
    pub sub: String,
    pub email: String,
    pub username: String,
    pub avatar_url: Option<String>,
}

#[cfg(feature = "server")]
impl LoggedInData {
    pub fn from_session(
        data: auth::LoggedInData,
        orgs: Vec<crate::server::org::Membership>,
        selected: Option<i64>,
    ) -> Option<Self> {
        let org = crate::server::org::resolve(&orgs, selected)?.clone();
        Some(Self {
            org,
            orgs,
            id: data.id,
            sub: data.sub,
            email: data.email,
            username: data.username,
            avatar_url: data.avatar_url,
        })
    }
}
