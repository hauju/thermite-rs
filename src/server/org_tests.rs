//! Exercise the real session, page, REST and MCP boundaries on loopback.
use super::*;
use crate::server::{
    api_key, org,
    test_support::{pending_transfer, seed_user},
};
use org::TransferDecision::{Accept, Cancel, Decline};
use serde_json::{Value, json};
use uuid::Uuid;

const ORIGIN: &str = "http://localhost:8099";

async fn sign_in(base: &str) -> String {
    let response = client()
        .post(format!("{base}/auth/session/password/verify"))
        .header("Origin", ORIGIN)
        .json(&json!({"email":"alice@example.test","password":"hunter2"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    response.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string()
}

pub(super) async fn tool(
    base: &str,
    token: &str,
    session: &str,
    name: &str,
    arguments: Value,
) -> Value {
    let (_, _, payload) = mcp_call(base, token, Some(session), json!({
        "jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":name,"arguments":arguments}
    })).await;
    let payload = payload.unwrap();
    assert!(payload.get("error").is_none(), "{name}: {payload}");
    payload["result"].clone()
}

#[sqlx::test(migrations = false)]
async fn upgrade_keeps_legacy_users_projects_and_keys_together(pool: PgPool) {
    let migrations = sqlx::migrate!();
    migrations.run_to(27, &pool).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO users (sub,email) VALUES ('alice','alice@example.test'), ('bob','bob@example.test');
         INSERT INTO projects (slug,name,public_key) VALUES ('legacy','Legacy','public');
         INSERT INTO api_keys (user_id,name,prefix,hash) SELECT id,'CLI','prefix','hash' FROM users WHERE sub='alice';"
    ).execute(&pool).await.unwrap();
    migrations.run(&pool).await.unwrap();

    let users: Vec<String> = sqlx::query_scalar(
        "SELECT u.sub FROM projects p JOIN api_keys k ON k.org_id=p.org_id
         JOIN organization_members m ON m.org_id=p.org_id JOIN users u ON u.id=m.user_id
         JOIN organizations personal ON personal.personal_for=u.id
         JOIN organization_members own ON own.org_id=personal.id AND own.user_id=u.id
         WHERE m.role IN ('owner','admin') AND own.role='owner' AND personal.id<>p.org_id ORDER BY u.sub",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(users, ["alice", "bob"]);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM organization_members WHERE org_id=1 AND role='owner'"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        1
    );
}

// The page router uses a process-wide AppState. Exercise a real pre-upgrade
// cookie in the same fixture as the other page tests.
pub(super) async fn legacy_demo_session(session: tower_sessions::Session, state: AppState) {
    let demo = seed_user(&state.db, "demo").await;
    sqlx::query("UPDATE users SET sub='demo' WHERE id=$1")
        .bind(demo)
        .execute(&state.db.pool)
        .await
        .unwrap();
    auth::login(
        &session,
        &auth::LoggedInData {
            id: demo.to_string(),
            sub: "demo".into(),
            email: "demo@example.test".into(),
            username: "demo".into(),
            avatar_url: None,
            id_token: "dev_mode_token".into(),
        },
    )
    .await
    .unwrap();
}

pub(super) async fn upgrade_retires_demo_access(pool: &PgPool, base: &str) {
    let db = Database::from_pool(pool.clone());
    let http = client();
    let response = http
        .get(format!("{base}/legacy-session"))
        .send()
        .await
        .unwrap();
    let cookie = response.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let get = |path: &str| http.get(format!("{base}{path}")).header("cookie", cookie);
    assert_eq!(get("/dashboard").send().await.unwrap().status(), 200);
    let demo = sqlx::query_scalar("SELECT id FROM users WHERE sub='demo'")
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM organizations WHERE personal")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(get("/dashboard").send().await.unwrap().status(), 200);
    assert!(
        org::memberships(&db, demo)
            .await
            .unwrap()
            .iter()
            .any(|o| o.personal)
    );
    let key = crate::server::test_support::seed_api_key(&db, demo).await;
    org::create(&db, demo, "sandbox").await.unwrap();
    let team = org::memberships(&db, demo).await.unwrap().pop().unwrap();
    org::create_invite(&db, &team, "guest@example.test", "member")
        .await
        .unwrap();
    api_key::create(&db, demo, team.id, "visitor")
        .await
        .unwrap();
    sqlx::raw_sql(
        "INSERT INTO user_passkeys(user_id,credential_id,public_key) SELECT id,'demo','key' FROM users;
         INSERT INTO oauth_client_approvals(user_id,client_id,org_id) SELECT id,'app',1 FROM users;
         INSERT INTO oauth_codes(code,client_id,redirect_uri,code_challenge,user_id,scope,expires_at,org_ids)
         SELECT 'code','app','uri','challenge',id,'read',now(),'{1}' FROM users;"
    ).execute(pool).await.unwrap();

    sqlx::migrate!().run(pool).await.unwrap();
    for query in [
        "SELECT count(*) FROM users",
        "SELECT count(*) FROM api_keys",
        "SELECT count(*) FROM organization_members",
        "SELECT count(*) FROM organization_invites",
        "SELECT count(*) FROM user_passkeys",
        "SELECT count(*) FROM oauth_codes",
        "SELECT count(*) FROM oauth_client_approvals",
    ] {
        let count: i64 = sqlx::query_scalar(query).fetch_one(pool).await.unwrap();
        assert_eq!(count, 0, "{query}");
    }
    let orgs: Vec<i64> = sqlx::query_scalar("SELECT id FROM organizations")
        .fetch_all(pool)
        .await
        .unwrap();
    assert_eq!(orgs, [1]);
    use auth::AuthUserStore;
    let store = AppAuthUserStore::new(test_state(db.clone()));
    assert!(
        store.has_any_users().await.unwrap(),
        "retirement must not reopen bootstrap"
    );
    assert!(api_key::verify(&db, &key).await.unwrap().is_empty());
    for path in [
        "passkey/enroll/options",
        "passkey/enroll/verify",
        "session/accept-tos",
    ] {
        let res = http
            .post(format!("{base}/auth/{path}"))
            .header("origin", ORIGIN)
            .header("cookie", cookie)
            .json(&json!({"credential":{}}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 401, "{path}");
    }
    let dashboard = get("/dashboard").send().await.unwrap();
    assert!(
        dashboard.headers()["location"]
            .to_str()
            .unwrap()
            .starts_with("/login?")
    );
    assert_eq!(get("/login").send().await.unwrap().status(), 200);
}

#[sqlx::test(migrations = false)]
async fn retiring_demo_preserves_personal_project_history_in_isolation(pool: PgPool) {
    let migrations = sqlx::migrate!();
    migrations.run_to(31, &pool).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO users(sub,email) VALUES ('demo','demo@example.test');
         SELECT ensure_personal_org(id) FROM users;
         INSERT INTO projects(org_id,slug,name,public_key) SELECT id,'demo','Demo','key' FROM organizations WHERE personal;
         UPDATE projects SET alert_email='visitor@example.test', alert_webhook='https://visitor.test';
         INSERT INTO project_keys(project_id,public_key) SELECT id,public_key FROM projects;
         INSERT INTO project_keys(project_id,public_key,label) SELECT id,'other','worker' FROM projects;
         INSERT INTO issues(project_id,fingerprint_hash,title,level,first_seen,last_seen)
            SELECT id,'abc','Crash','error',now(),now() FROM projects;
         INSERT INTO issue_activity(issue_id,kind,actor) SELECT id,'status','Demo' FROM issues;
         INSERT INTO issue_analyses(issue_id,source,summary,metadata)
            SELECT id,'Demo','note',jsonb_build_object('kind','note') FROM issues;"
    ).execute(&pool).await.unwrap();
    migrations.run(&pool).await.unwrap();
    let saved: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM issue_analyses a JOIN issue_activity h USING(issue_id)
         JOIN issues i ON i.id=a.issue_id JOIN projects p ON p.id=i.project_id
         JOIN organizations o ON o.id=p.org_id
         WHERE a.source='Demo' AND h.actor='Demo' AND NOT o.personal AND o.id<>1
           AND p.alert_email IS NULL AND p.alert_webhook IS NULL
           AND NOT EXISTS (SELECT FROM project_keys WHERE project_id=p.id)
           AND NOT EXISTS (SELECT FROM organization_members WHERE org_id=o.id))",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(saved);
    let id: i64 = sqlx::query_scalar("SELECT id FROM projects WHERE slug='demo'")
        .fetch_one(&pool)
        .await
        .unwrap();
    let base = serve(pool).await;
    for key in ["key", "other"] {
        let response = client()
            .post(format!("{base}/api/{id}/envelope/?sentry_key={key}"))
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 401);
    }
}

pub(super) async fn page_rest_and_mcp_cannot_read_or_change_a_foreign_project(
    pool: PgPool,
    base: String,
) {
    let db = Database::from_pool(pool.clone());
    let bob = seed_user(&db, "bob").await;
    org::create(&db, bob, "bobs-team").await.unwrap();
    let other = org::memberships(&db, bob).await.unwrap().pop().unwrap();
    let project: i64 = sqlx::query_scalar(
        "INSERT INTO projects (org_id,slug,name,public_key) VALUES ($1,'private','Private','secret') RETURNING id")
        .bind(other.id).fetch_one(&pool).await.unwrap();
    let issue: i64 = sqlx::query_scalar(
        "INSERT INTO issues (project_id,fingerprint_hash,title,level,first_seen,last_seen)
         VALUES ($1,'abc','private payload','error',now(),now()) RETURNING id",
    )
    .bind(project)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(org::delete(&db, &other).await.is_err());
    let event = Uuid::new_v4();
    sqlx::query("INSERT INTO events(event_id,project_id,issue_id,timestamp,level,data) VALUES ($1,$2,$3,now(),'error','{}')")
        .bind(event).bind(project).bind(issue).execute(&pool).await.unwrap();
    let trace = "1234567890abcdef1234567890abcdef";
    sqlx::query(
        "INSERT INTO trace_spans(project_id,trace_id,span_id,service,name,start_ns,end_ns,failed)
        VALUES ($1,$2,'1234567890abcdef','api','secret',1,2,true)",
    )
    .bind(project)
    .bind(trace)
    .execute(&pool)
    .await
    .unwrap();
    let notification: i64 = sqlx::query_scalar(
        "INSERT INTO notifications(project_id,issue_id,kind,alert_failed_at) VALUES ($1,$2,'new_issue',now()) RETURNING id")
        .bind(project).bind(issue).fetch_one(&pool).await.unwrap();
    sqlx::query("INSERT INTO projects (org_id,slug,name,public_key) VALUES (1,'public','Public','hidden-dsn')").execute(&pool).await.unwrap();
    let public_issue: i64 = sqlx::query_scalar("INSERT INTO issues (project_id,fingerprint_hash,title,level,first_seen,last_seen)
        SELECT id,'demo','public payload','error',now(),now() FROM projects WHERE slug='public' RETURNING id").fetch_one(&pool).await.unwrap();
    let public = client()
        .get(format!("{base}/projects/public"))
        .send()
        .await
        .unwrap();
    assert_eq!(public.status(), 200);
    assert!(!public.text().await.unwrap().contains("hidden-dsn"));
    for path in ["/projects/private".into(), format!("/issues/{issue}")] {
        let response = client().get(format!("{base}{path}")).send().await.unwrap();
        assert!(
            response.status().is_redirection() || response.status() == 404,
            "{path}"
        );
    }
    let cookie = sign_in(&base).await;
    let alice: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email='alice@example.test'")
        .fetch_one(&pool)
        .await
        .unwrap();
    let orgs = org::memberships(&db, alice).await.unwrap();
    assert_eq!(orgs.len(), 2);
    assert_eq!(org::resolve(&orgs, Some(1)).unwrap().role, "owner");
    let personal = org::resolve(&orgs, None).unwrap();
    let (token, _) = api_key::create(&db, alice, personal.id, "CLI")
        .await
        .unwrap();

    let http = client();
    for path in ["/dashboard", "/projects", "/settings"] {
        let response = http
            .get(format!("{base}{path}"))
            .header("cookie", &cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "{path}");
        assert!(!response.text().await.unwrap().contains("/projects/private"));
    }
    for path in ["/projects/private".into(), format!("/issues/{issue}")] {
        let response = http
            .get(format!("{base}{path}"))
            .header("cookie", &cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 404, "{path}");
    }
    for path in [
        "/projects/public".to_owned(),
        format!("/issues/{public_issue}"),
    ] {
        let response = http
            .get(format!("{base}{path}"))
            .header("cookie", &cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "{path}");
        let html = response.text().await.unwrap();
        assert!(!html.contains("hidden-dsn") && !html.contains("/projects/public/settings"));
    }
    let post = |path: &str| {
        http.post(format!("{base}{path}"))
            .header("cookie", &cookie)
            .header("origin", &base)
    };
    assert_eq!(
        post("/dashboard/switch")
            .form(&[("org", other.id)])
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        post(&format!("/issues/{issue}/status"))
            .form(&json!({"org":personal.id,"action":"resolve"}))
            .send()
            .await
            .unwrap()
            .status(),
        303
    );
    assert_eq!(
        post("/projects/private/settings/name")
            .form(&json!({"org":personal.id,"name":"stolen"}))
            .send()
            .await
            .unwrap()
            .status(),
        303
    );

    let api = format!("{base}/api/v1");
    for path in [
        "projects/private/issues".into(),
        format!("issues/{issue}"),
        format!("events/{event}"),
        format!("issues/{issue}/events"),
        format!("issues/{issue}/analyses"),
    ] {
        assert_eq!(
            http.get(format!("{api}/{path}"))
                .bearer_auth(&token)
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
    }
    assert_eq!(
        http.delete(format!("{api}/projects/private"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        http.post(format!("{api}/triage/{notification}/ack"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    for path in [
        format!("triage/{notification}/release"),
        format!("alerts/{notification}/retry"),
    ] {
        assert_eq!(
            http.post(format!("{api}/{path}"))
                .bearer_auth(&token)
                .send()
                .await
                .unwrap()
                .status(),
            404,
            "{path}"
        );
    }
    let claimed: Value = http
        .post(format!("{api}/triage/claim"))
        .bearer_auth(&token)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(claimed, json!([]));

    let session = mcp_handshake(&base, &token, "2025-06-18").await;
    for (name, args) in [
        ("list_issues", json!({"project":"private"})),
        ("setup_project", json!({"slug":"private"})),
        ("get_issue", json!({"issue_id":issue})),
        ("get_event", json!({"event_id":event})),
        ("get_trace", json!({"project":"private","trace_id":trace})),
        ("list_failed_traces", json!({"project":"private"})),
        ("get_agent_stats", json!({"project":"private"})),
        (
            "deployment_impact",
            json!({"project":"private","release":"sha","live_at":"2026-01-01T00:00:00Z"}),
        ),
        ("compare_models", json!({"project":"private"})),
        ("list_expensive_runs", json!({"project":"private"})),
        ("list_slow_tools", json!({"project":"private"})),
        (
            "build_agent_report",
            json!({"project":"private","panels":["service_map"]}),
        ),
        (
            "save_agent_report",
            json!({"report":{"project":"private","panels":["service_map"]},"notes":{"title":"Private","findings":["test"]}}),
        ),
        ("fix_record", json!({"project":"private"})),
        ("pending_triage", json!({"project":"private"})),
        (
            "post_analysis",
            json!({"issue_id":issue,"summary":"not mine"}),
        ),
        (
            "set_issue_status",
            json!({"issue_id":issue,"status":"resolved"}),
        ),
        ("ack_triage", json!({"notification_id":notification})),
    ] {
        let result = tool(&base, &token, &session, name, args).await;
        assert_eq!(result["isError"], true, "{name}: {result}");
    }
    let row: (String,String,bool,i64) = sqlx::query_as(
        "SELECT p.name,i.status,n.claimed_at IS NULL AND n.acked_at IS NULL,(SELECT count(*) FROM issue_analyses)
         FROM projects p JOIN issues i ON i.project_id=p.id JOIN notifications n ON n.issue_id=i.id WHERE p.id=$1")
        .bind(project).fetch_one(&pool).await.unwrap();
    assert_eq!(row, ("Private".into(), "unresolved".into(), true, 0));

    // Exercise the same session after a switch and after membership is removed.
    assert_eq!(
        post("/settings/organizations")
            .form(&[("slug", "team")])
            .send()
            .await
            .unwrap()
            .status(),
        303
    );
    let invite_bob = |id: i64| {
        post("/settings/invites")
            .form(&json!({"org":id, "email":"bob@example.test", "role":"member"}))
    };
    // A stale tab must not grant access to the newly selected organization.
    assert_eq!(invite_bob(personal.id).send().await.unwrap().status(), 400);
    let team_id = org::memberships(&db, alice)
        .await
        .unwrap()
        .pop()
        .unwrap()
        .id;
    for (path, mut fields) in [
        ("/projects/svc/settings/name", json!({"name":"changed"})),
        ("/projects/svc/settings/repo", json!({"repo_url":""})),
        (
            "/projects/svc/settings/alerts",
            json!({"alert_email":"","alert_webhook":""}),
        ),
        ("/projects/svc/settings/keys", json!({"label":"cli"})),
        ("/projects/svc/settings/keys/revoke", json!({"label":"cli"})),
        ("/projects/svc/settings/delete", json!({"confirm":"svc"})),
        (
            "/projects/svc/status",
            json!({"action":"resolve","ids":issue}),
        ),
        ("/issues/1/status", json!({"action":"resolve"})),
        ("/issues/1/note", json!({"text":"test"})),
        ("/dashboard/retry", json!({"id":notification})),
        ("/settings/keys/revoke", json!({"id":event})),
        (
            "/settings/keys/extend",
            json!({"id":event,"destination":team_id}),
        ),
        (
            "/playground/raise",
            json!({"project":project,"env":"test","release":"v1","kind":"x","burst":1}),
        ),
    ] {
        fields["org"] = json!(personal.id);
        assert_eq!(
            post(path).form(&fields).send().await.unwrap().status(),
            400,
            "{path}"
        );
    }
    let created = invite_bob(team_id).send().await.unwrap();
    assert_eq!(created.status(), 200);
    assert_eq!(created.headers()["cache-control"], "no-store");
    let html = created.text().await.unwrap();
    assert!(html.contains("data-copy="));
    let bob_token = html
        .split("/invite/")
        .nth(1)
        .unwrap()
        .split(['"', '<'])
        .next()
        .unwrap();
    assert_eq!(org::memberships(&db, bob).await.unwrap().len(), 2);
    org::accept_invite(&db, bob, bob_token).await.unwrap();
    let response = post("/settings/keys")
        .form(&json!({"org":team_id, "name":"local"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 303);
    let key = api_key::list(&db, alice, team_id).await.unwrap().remove(0);
    api_key::extend(&db, alice, team_id, 1, key.id)
        .await
        .unwrap();
    let response = post("/settings/keys/extend")
        .form(&json!({"org":team_id, "destination":personal.id, "id":key.id}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 303);
    let settings = http
        .get(format!("{base}/settings"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(settings.contains("Also reaches ") && settings.contains(&personal.slug));
    assert!(!settings.contains("Add to organization"));

    let team = org::memberships(&db, bob).await.unwrap().pop().unwrap();
    assert_eq!((team.slug.as_str(), team.role.as_str()), ("team", "member"));
    assert!(settings.contains("Propose transfer"));
    let proposal = post("/settings/members")
        .form(&json!({"org":team_id, "user":bob, "action":"transfer"}))
        .send()
        .await
        .unwrap();
    assert_eq!(proposal.status(), 303);
    let settings = || async {
        http.get(format!("{base}/settings"))
            .header("cookie", &cookie)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    };
    assert!(settings().await.contains("Cancel transfer"));
    let id = pending_transfer(&db, &team).await;
    org::decide_transfer(&db, &team, id, Accept).await.unwrap();
    let bob_orgs = org::memberships(&db, bob).await.unwrap();
    let owner = org::resolve(&bob_orgs, Some(team_id)).unwrap();
    org::change_member(&db, owner, alice, org::Action::Transfer)
        .await
        .unwrap();
    let id = pending_transfer(&db, owner).await;
    let html = settings().await;
    assert!(html.contains("Accept ownership") && html.contains("Decline"));
    assert!(html.contains(&id.to_string()));
    let accepted = post("/settings/transfer")
        .form(&json!({"org":team_id, "id":id, "decision":"accept"}))
        .send()
        .await
        .unwrap();
    assert_eq!(accepted.status(), 303);
    assert!(settings().await.contains("Propose transfer"));
    let invite = org::create_invite(&db, &other, "alice@example.test", "member")
        .await
        .unwrap();
    let path = format!("/invite/{invite}");
    assert_eq!(
        http.get(format!("{base}{path}"))
            .header("cookie", &cookie)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(post(&path).send().await.unwrap().status(), 303);
    assert_eq!(invite_bob(other.id).send().await.unwrap().status(), 403);
    assert_eq!(
        post("/projects/new")
            .form(&json!({"org":other.id,"slug":"no","name":"no"}))
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        post("/projects/private/settings/name")
            .form(&json!({"org":other.id,"name":"stolen"}))
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        http.get(format!("{base}/projects/private/settings"))
            .header("cookie", &cookie)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    sqlx::query("UPDATE projects SET alert_email='secret@example.test', alert_webhook='https://secret.test' WHERE id=$1").bind(project).execute(&pool).await.unwrap();
    let (member_key, _) = api_key::create(&db, alice, other.id, "member")
        .await
        .unwrap();
    let projects = || http.get(format!("{api}/projects")).bearer_auth(&member_key);
    let list: Value = projects().send().await.unwrap().json().await.unwrap();
    let session = mcp_handshake(&base, &member_key, "2025-06-18").await;
    let mcp = tool(&base, &member_key, &session, "list_projects", json!({})).await;
    for data in [
        list,
        serde_json::from_str(mcp["content"][0]["text"].as_str().unwrap()).unwrap(),
    ] {
        assert_eq!(data[0]["slug"], "private");
        assert!(data[0]["alert_email"].is_null() && data[0]["alert_webhook"].is_null());
    }
    let dashboard = || {
        http.get(format!("{base}/dashboard"))
            .header("cookie", &cookie)
    };
    assert!(
        dashboard()
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
            .contains("/projects/private")
    );
    org::change_member(&db, &other, alice, org::Action::Remove)
        .await
        .unwrap();
    assert_eq!(projects().send().await.unwrap().status(), 401);
    let invite = org::create_invite(&db, &other, "alice@example.test", "member")
        .await
        .unwrap();
    org::accept_invite(&db, alice, &invite).await.unwrap();
    assert_eq!(projects().send().await.unwrap().status(), 401);
    org::change_member(&db, &other, alice, org::Action::Remove)
        .await
        .unwrap();
    assert!(
        !dashboard()
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
            .contains("/projects/private")
    );
    // The global page state outlives this test database.
    pool.close().await;
}

#[sqlx::test]
async fn concurrent_admin_logins_promote_an_existing_member_once(pool: PgPool) {
    let db = Database::from_pool(pool.clone());
    let alice = seed_user(&db, "alice").await;
    sqlx::query("INSERT INTO organization_members VALUES (1,$1,'member')")
        .bind(alice)
        .execute(&pool)
        .await
        .unwrap();
    let base = serve_with_state(pool, Router::new(), |state| {
        with_admin_credential(state, "alice@example.test", "hunter2");
    })
    .await;
    tokio::join!(sign_in(&base), sign_in(&base));
    let orgs = org::memberships(&db, alice).await.unwrap();
    assert_eq!(org::resolve(&orgs, Some(1)).unwrap().role, "owner");
}

#[sqlx::test]
async fn oauth_consent_issues_independently_revocable_grants(pool: PgPool) {
    let db = Database::from_pool(pool.clone());
    let base = serve_with_state(pool.clone(), Router::new(), |state| {
        with_admin_credential(state, "alice@example.test", "hunter2");
    })
    .await;
    // A configured admin cannot take over an already owned instance.
    let operator = seed_user(&db, "operator").await;
    sqlx::query("INSERT INTO organization_members VALUES (1,$1,'owner')")
        .bind(operator)
        .execute(&pool)
        .await
        .unwrap();
    let cookie = sign_in(&base).await;
    let user: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email='alice@example.test'")
        .fetch_one(&pool)
        .await
        .unwrap();
    let alpha = org::create(&db, user, "alpha").await.unwrap();
    let beta = org::create(&db, user, "beta").await.unwrap();
    let callback = "http://localhost:9999/callback";
    let http = client();
    let registration: Value = http
        .post(format!("{base}/oauth/register"))
        .json(&json!({
            "redirect_uris":[callback],"client_name":"Agent"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let client_id = registration["client_id"].as_str().unwrap();
    let consent = || {
        http.get(format!("{base}/oauth/authorize"))
            .header("cookie", &cookie)
            .query(&[
                ("client_id", client_id),
                ("redirect_uri", callback),
                ("response_type", "code"),
                (
                    "code_challenge",
                    "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
                ),
                ("code_challenge_method", "S256"),
            ])
    };
    let first = consent().send().await.unwrap().text().await.unwrap();
    let csrf = first
        .split("name=\"csrf_token\" value=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    let refused = http
        .post(format!("{base}/oauth/authorize/decision"))
        .header("cookie", &cookie)
        .header("origin", ORIGIN)
        .form(&[
            ("csrf_token", csrf),
            ("decision", "approve"),
            ("org_id", "1"),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), 400);
    let html = consent().send().await.unwrap().text().await.unwrap();
    assert_eq!(html.matches("type=\"checkbox\"").count(), 3, "{html}");
    let csrf = html
        .split("name=\"csrf_token\" value=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    let response = http
        .post(format!("{base}/oauth/authorize/decision"))
        .header("cookie", &cookie)
        .header("origin", ORIGIN)
        .form(&[
            ("csrf_token", csrf),
            ("decision", "approve"),
            ("org_id", &alpha.to_string()),
            ("org_id", &beta.to_string()),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 303, "{:?}", response.text().await);
    let redirect = url::Url::parse(response.headers()["location"].to_str().unwrap()).unwrap();
    let code = redirect.query_pairs().find(|(k, _)| k == "code").unwrap().1;
    let result: Value = http
        .post(format!("{base}/oauth/token"))
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code.as_ref()),
            ("client_id", client_id),
            ("redirect_uri", callback),
            (
                "code_verifier",
                "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk",
            ),
        ])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = result["access_token"].as_str().unwrap();
    let page = consent().send().await.unwrap().text().await.unwrap();
    assert_eq!(
        page.matches("<strong>First use</strong>").count(),
        1,
        "{page}"
    );
    let grants = api_key::verify(&db, token).await.unwrap();
    assert_eq!(grants.len(), 2);
    let a = api_key::list(&db, user, alpha).await.unwrap();
    let b = api_key::list(&db, user, beta).await.unwrap();
    assert_eq!((a.len(), b.len()), (1, 1));
    assert_ne!(a[0].id, b[0].id);
    let personal = org::memberships(&db, user).await.unwrap()[0].id;
    assert!(
        api_key::extend(&db, user, alpha, personal, a[0].id)
            .await
            .is_err()
    );
    assert!(!api_key::revoke(&db, user, beta, a[0].id).await.unwrap());
    let session = mcp_handshake(&base, token, "2025-06-18").await;
    let list = tool(&base, token, &session, "list_projects", json!({})).await;
    assert_eq!(list["structuredContent"], json!({"alpha":[],"beta":[]}));
    assert!(api_key::revoke(&db, user, alpha, a[0].id).await.unwrap());
    let list = tool(&base, token, &session, "list_projects", json!({})).await;
    assert_eq!(list["content"][0]["text"], "[]", "{list}");
    let identity = tool(&base, token, &session, "whoami", json!({})).await;
    assert_eq!(
        identity["structuredContent"]["organizations"][0]["slug"],
        "beta"
    );

    // The remaining OAuth grant must die with membership too.
    let bob = seed_user(&db, "bob").await;
    let orgs = org::memberships(&db, user).await.unwrap();
    let owner = org::resolve(&orgs, Some(beta)).unwrap();
    let invite = org::create_invite(&db, owner, "bob@example.test", "member")
        .await
        .unwrap();
    org::accept_invite(&db, bob, &invite).await.unwrap();
    org::change_member(&db, owner, bob, org::Action::Transfer)
        .await
        .unwrap();
    let orgs = org::memberships(&db, bob).await.unwrap();
    let target = org::resolve(&orgs, Some(beta)).unwrap();
    org::decide_transfer(&db, target, pending_transfer(&db, target).await, Accept)
        .await
        .unwrap();
    let orgs = org::memberships(&db, bob).await.unwrap();
    let owner = org::resolve(&orgs, Some(beta)).unwrap();
    org::change_member(&db, owner, user, org::Action::Remove)
        .await
        .unwrap();
    assert_eq!(
        server::oauth::store::approved_orgs(&db, user, client_id)
            .await
            .unwrap(),
        [alpha]
    );
    assert_eq!(
        http.get(format!("{base}/api/v1/projects"))
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );

    // The account can disappear while the consent form is open.
    let csrf = page
        .split("name=\"csrf_token\" value=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    sqlx::query("DELETE FROM organizations WHERE personal_for=$1")
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM users WHERE id=$1")
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
    let decision = http
        .post(format!("{base}/oauth/authorize/decision"))
        .header("cookie", &cookie)
        .header("origin", ORIGIN)
        .form(&[
            ("csrf_token", csrf),
            ("decision", "approve"),
            ("org_id", &alpha.to_string()),
        ]);
    let resume = http
        .get(format!("{base}/oauth/authorize/resume"))
        .header("cookie", &cookie);
    for req in [decision, resume, consent()] {
        let response = req.send().await.unwrap();
        assert_eq!(response.status(), 303);
        assert_eq!(
            response.headers()["location"],
            "/login?redirect_url=/oauth/authorize/resume"
        );
    }
}

#[sqlx::test]
async fn extended_key_requires_a_target_and_rechecks_role_and_membership(pool: PgPool) {
    let db = Database::from_pool(pool.clone());
    let user = seed_user(&db, "alice").await;
    let other = seed_user(&db, "bob").await;
    let alpha = org::create(&db, user, "alpha").await.unwrap();
    let beta = org::create(&db, other, "beta").await.unwrap();
    let (token, key) = api_key::create(&db, user, alpha, "CLI").await.unwrap();
    assert!(
        api_key::extend(&db, user, alpha, beta, key.id)
            .await
            .is_err()
    );
    let owner = org::memberships(&db, other).await.unwrap().pop().unwrap();
    let invite = org::create_invite(&db, &owner, "alice@example.test", "admin")
        .await
        .unwrap();
    org::accept_invite(&db, user, &invite).await.unwrap();
    api_key::extend(&db, user, alpha, beta, key.id)
        .await
        .unwrap();
    let beta_key = api_key::list(&db, other, beta).await.unwrap().remove(0);
    assert_eq!(
        api_key::also_reaches(&db, user, alpha).await.unwrap(),
        [(key.id, beta)]
    );
    assert!(
        api_key::also_reaches(&db, other, beta)
            .await
            .unwrap()
            .is_empty()
    );
    let personal = org::memberships(&db, other).await.unwrap()[0].id;
    assert!(
        api_key::extend(&db, other, beta, personal, beta_key.id)
            .await
            .is_err()
    );

    let base = serve(pool.clone()).await;
    let session = mcp_handshake(&base, &token, "2025-06-18").await;
    let call = |name, args| tool(&base, &token, &session, name, args);
    for (name, args) in [
        ("claim_triage", json!({})),
        ("get_issue", json!({"issue_id":1})),
        ("list_issues", json!({"project":"svc"})),
    ] {
        let result = call(name, args).await;
        assert_eq!(result["isError"], true, "{result}");
        let msg = result["content"][0]["text"].as_str().unwrap();
        assert!(msg.contains("alpha") && msg.contains("beta"), "{msg}");
    }
    let made = call("create_project", json!({"slug":"beta/svc"})).await;
    assert_eq!(made["structuredContent"]["slug"], "svc", "{made}");
    let list = call("list_projects", json!({})).await;
    assert_eq!(list["structuredContent"]["alpha"], json!([]));
    assert_eq!(list["structuredContent"]["beta"][0]["slug"], "svc");
    let list = call(
        "list_issues",
        json!({"organization":"beta","project":"svc"}),
    )
    .await;
    assert_eq!(list["content"][0]["text"], "[]", "{list}");
    let list = call(
        "list_issues",
        json!({"organization":"alpha","project":"beta/svc"}),
    )
    .await;
    assert_eq!(list["isError"], true);
    let api = format!("{base}/api/v1/projects");
    assert_eq!(
        client()
            .get(&api)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    sqlx::query("UPDATE organization_members SET role='member' WHERE user_id=$1 AND org_id=$2")
        .bind(user)
        .bind(beta)
        .execute(&pool)
        .await
        .unwrap();
    let result = call("create_project", json!({"slug":"beta/another"})).await;
    assert_eq!(result["isError"], true);
    assert_eq!(
        client()
            .delete(format!("{api}/svc?organization=beta"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    sqlx::query("DELETE FROM organization_members WHERE user_id=$1 AND org_id=$2")
        .bind(user)
        .bind(beta)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        call("list_projects", json!({})).await["content"][0]["text"],
        "[]"
    );
    assert_eq!(
        call("list_issues", json!({"project":"beta/svc"})).await["isError"],
        true
    );
    assert_eq!(
        call("create_project", json!({"slug":"single"})).await["structuredContent"]["slug"],
        "single"
    );
}

#[sqlx::test]
async fn invitations_require_consent_and_ownership_cannot_be_abandoned(pool: PgPool) {
    use org::Action::*;
    let db = Database::from_pool(pool.clone());
    let owner = seed_user(&db, "alice").await;
    let personal = org::memberships(&db, owner).await.unwrap().remove(0);
    assert_eq!(personal.slug, "alice");
    assert!(
        org::create_invite(&db, &personal, "bob@example.test", "member")
            .await
            .is_err()
    );
    assert!(
        org::change_member(&db, &personal, owner, Remove)
            .await
            .is_err()
    );
    assert!(org::delete(&db, &personal).await.is_err());
    org::create(&db, owner, "bob").await.unwrap();
    let team = org::memberships(&db, owner).await.unwrap().pop().unwrap();
    let invite = || org::create_invite(&db, &team, "Bob@example.test", "admin");
    let revoked = invite().await.unwrap();
    let bob = seed_user(&db, "bob").await;
    assert_eq!(org::memberships(&db, bob).await.unwrap()[0].slug, "bob-2");
    let pending = org::list_invites(&db, &team).await.unwrap();
    org::revoke_invite(&db, &team, pending[0].id).await.unwrap();
    assert!(org::accept_invite(&db, bob, &revoked).await.is_err());
    let replaced = invite().await.unwrap();
    let expired = invite().await.unwrap();
    assert!(org::accept_invite(&db, bob, &replaced).await.is_err());
    sqlx::query("UPDATE organization_invites SET expires_at=now()")
        .execute(&pool)
        .await
        .unwrap();
    assert!(org::accept_invite(&db, bob, &expired).await.is_err());
    let valid = invite().await.unwrap();
    let hash: String = sqlx::query_scalar("SELECT hash FROM organization_invites")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(hash, crypto::hash_api_key(&valid));
    assert_ne!(hash, valid);
    assert!(org::accept_invite(&db, owner, &valid).await.is_err());
    assert_eq!(org::accept_invite(&db, bob, &valid).await.unwrap(), team.id);
    assert!(org::accept_invite(&db, bob, &valid).await.is_err());
    let orgs = org::memberships(&db, bob).await.unwrap();
    assert!(orgs.iter().find(|o| o.personal).unwrap().id > team.id);
    assert!(org::resolve(&orgs, None).unwrap().personal);
    assert!(org::resolve(&orgs, Some(i64::MAX)).unwrap().personal);
    let admin = org::resolve(&orgs, Some(team.id)).unwrap();
    assert!(
        org::create_invite(&db, admin, "another@example.test", "admin")
            .await
            .is_err()
    );
    let member_link = org::create_invite(&db, admin, "another@example.test", "member")
        .await
        .unwrap();
    let another = seed_user(&db, "another").await;
    org::accept_invite(&db, another, &member_link)
        .await
        .unwrap();
    org::change_member(&db, admin, another, Remove)
        .await
        .unwrap();
    assert!(org::change_member(&db, admin, owner, Remove).await.is_err());
    assert!(org::change_member(&db, &team, owner, Remove).await.is_err());
    assert!(org::change_member(&db, &team, owner, Member).await.is_err());
    assert!(
        org::change_member(&db, &team, Uuid::new_v4(), Transfer)
            .await
            .is_err()
    );
    assert!(org::delete(&db, admin).await.is_err());
    org::change_member(&db, &team, bob, Member).await.unwrap();
    org::change_member(&db, &team, bob, Admin).await.unwrap();
    let elevated = org::create_invite(&db, &team, "another@example.test", "admin")
        .await
        .unwrap();
    org::create_invite(&db, &team, "ordinary@example.test", "member")
        .await
        .unwrap();
    org::change_member(&db, &team, bob, Transfer).await.unwrap();
    let id = pending_transfer(&db, admin).await;
    assert_eq!(org::list_invites(&db, &team).await.unwrap().len(), 2);
    org::decide_transfer(&db, admin, id, Accept).await.unwrap();
    assert!(org::accept_invite(&db, another, &elevated).await.is_err());
    let pending = org::list_invites(&db, &team).await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].email, "ordinary@example.test");
    assert!(org::delete(&db, &team).await.is_err());
    let alice_orgs = org::memberships(&db, owner).await.unwrap();
    org::change_member(
        &db,
        org::resolve(&alice_orgs, Some(team.id)).unwrap(),
        owner,
        Remove,
    )
    .await
    .unwrap();
    let bob_orgs = org::memberships(&db, bob).await.unwrap();
    org::delete(&db, org::resolve(&bob_orgs, Some(team.id)).unwrap())
        .await
        .unwrap();
}

#[sqlx::test]
async fn ownership_requires_the_named_members_live_consent(pool: PgPool) {
    use org::Action::{Remove, Transfer};
    let db = Database::from_pool(pool.clone());
    let alice = seed_user(&db, "alice").await;
    let bob = seed_user(&db, "bob").await;
    let eve = seed_user(&db, "eve").await;
    let team = org::create(&db, alice, "team").await.unwrap();
    let owner = org::memberships(&db, alice).await.unwrap().pop().unwrap();
    for (user, email) in [(bob, "bob@example.test"), (eve, "eve@example.test")] {
        let invite = org::create_invite(&db, &owner, email, "member")
            .await
            .unwrap();
        org::accept_invite(&db, user, &invite).await.unwrap();
    }
    let target = org::memberships(&db, bob).await.unwrap().pop().unwrap();
    let other = org::memberships(&db, eve).await.unwrap().pop().unwrap();
    let propose = || async {
        org::change_member(&db, &owner, bob, Transfer)
            .await
            .unwrap();
        pending_transfer(&db, &target).await
    };
    assert!(
        org::change_member(&db, &other, bob, Transfer)
            .await
            .is_err()
    );
    let first = propose().await;
    assert_eq!(pending_transfer(&db, &owner).await, first);
    assert!(
        org::decide_transfer(&db, &owner, first, Accept)
            .await
            .is_err()
    );
    assert!(
        org::decide_transfer(&db, &other, first, Accept)
            .await
            .is_err()
    );
    assert!(
        org::decide_transfer(&db, &target, first, Cancel)
            .await
            .is_err()
    );
    org::decide_transfer(&db, &target, first, Decline)
        .await
        .unwrap();

    let second = propose().await;
    assert!(
        org::decide_transfer(&db, &target, first, Accept)
            .await
            .is_err()
    );
    org::decide_transfer(&db, &owner, second, Cancel)
        .await
        .unwrap();
    assert!(
        org::decide_transfer(&db, &target, second, Accept)
            .await
            .is_err()
    );

    let expired = propose().await;
    sqlx::query("UPDATE organization_transfers SET expires_at=now()")
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        org::decide_transfer(&db, &target, expired, Accept)
            .await
            .is_err()
    );

    let stale = propose().await;
    org::change_member(&db, &target, bob, Remove).await.unwrap();
    let invite = org::create_invite(&db, &owner, "bob@example.test", "member")
        .await
        .unwrap();
    org::accept_invite(&db, bob, &invite).await.unwrap();
    assert!(
        org::decide_transfer(&db, &target, stale, Accept)
            .await
            .is_err()
    );

    let id = propose().await;
    let accept = || org::decide_transfer(&db, &target, id, Accept);
    let (a, b) = tokio::join!(accept(), accept());
    assert_ne!(a.is_ok(), b.is_ok());
    for (user, role) in [(bob, "owner"), (alice, "admin")] {
        let orgs = org::memberships(&db, user).await.unwrap();
        assert_eq!(org::resolve(&orgs, Some(team)).unwrap().role, role);
    }
}

#[sqlx::test]
async fn invitations_follow_the_latest_inviter_and_their_role(pool: PgPool) {
    use org::Action::*;
    let db = Database::from_pool(pool);
    let alice = seed_user(&db, "alice").await;
    let bob = seed_user(&db, "bob").await;
    org::create(&db, alice, "team").await.unwrap();
    let owner = org::memberships(&db, alice).await.unwrap().pop().unwrap();
    let token = org::create_invite(&db, &owner, "bob@example.test", "admin")
        .await
        .unwrap();
    org::accept_invite(&db, bob, &token).await.unwrap();
    let admin = org::memberships(&db, bob).await.unwrap().pop().unwrap();
    let invite = |email| org::create_invite(&db, &admin, email, "member");
    invite("one@example.test").await.unwrap();
    invite("two@example.test").await.unwrap();
    org::create_invite(&db, &owner, "two@example.test", "member")
        .await
        .unwrap();
    org::change_member(&db, &owner, bob, Member).await.unwrap();
    let pending = org::list_invites(&db, &owner).await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].email, "two@example.test");
    org::change_member(&db, &owner, bob, Admin).await.unwrap();
    invite("two@example.test").await.unwrap();
    org::change_member(&db, &admin, bob, Remove).await.unwrap();
    assert!(org::list_invites(&db, &owner).await.unwrap().is_empty());
}

#[sqlx::test]
async fn only_a_live_invitation_opens_registration_for_its_address(pool: PgPool) {
    use auth::handlers::local_login::{
        StartSessionRequest, VerifyOtpRequest, start_session, verify_otp_handler,
    };
    use auth::{AuthError, AuthUserStore};
    use axum::Json;
    use tower_sessions::{MemoryStore, Session};

    struct Mailbox(std::sync::mpsc::Sender<String>);
    #[async_trait::async_trait]
    impl auth::AuthEmailSender for Mailbox {
        async fn send_verification_code(
            &self,
            _: &str,
            code: &str,
            _: u32,
        ) -> auth::AuthResult<()> {
            self.0.send(code.into()).unwrap();
            Ok(())
        }
    }

    let db = Database::from_pool(pool.clone());
    let owner = seed_user(&db, "owner").await;
    org::create(&db, owner, "team").await.unwrap();
    let team = org::memberships(&db, owner).await.unwrap().pop().unwrap();
    let state = test_state(db.clone());
    let store = Arc::new(AppAuthUserStore::new(state.clone()));
    let (tx, rx) = std::sync::mpsc::channel();
    let auth = auth::AuthState::local(
        store.clone(),
        Arc::new(Mailbox(tx)),
        Arc::new(server::passkey_store::AppAuthPasskeyStore::new(state)),
    );
    let config = auth::AuthConfig::default();
    let session = Session::new(None, Arc::new(MemoryStore::default()), None);
    let start = |email: &str| {
        start_session(
            Extension(auth.clone()),
            Extension(config.clone()),
            session.clone(),
            Default::default(),
            Json(StartSessionRequest {
                email: email.into(),
                redirect_url: None,
            }),
        )
    };
    let email = "guest@example.test";
    let invite = || org::create_invite(&db, &team, email, "member");
    invite().await.unwrap();
    assert!(matches!(
        start("guests@example.test").await,
        Err(AuthError::Unauthorized(_))
    ));
    sqlx::query("UPDATE organization_invites SET expires_at=now()")
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        start(email).await,
        Err(AuthError::Unauthorized(_))
    ));
    invite().await.unwrap();
    let id = org::list_invites(&db, &team).await.unwrap()[0].id;
    org::revoke_invite(&db, &team, id).await.unwrap();
    assert!(matches!(
        start(email).await,
        Err(AuthError::Unauthorized(_))
    ));
    assert!(rx.try_recv().is_err());

    let token = invite().await.unwrap();
    assert!(start("Guest@example.test").await.unwrap().otp_sent);
    let code = rx.try_recv().unwrap();
    let _ = verify_otp_handler(
        Extension(auth),
        Extension(config),
        session,
        Json(VerifyOtpRequest { code }),
    )
    .await
    .unwrap();
    let guest = store.get_user_by_email(email).await.unwrap().unwrap();
    let id = guest.id.parse().unwrap();
    assert!(org::memberships(&db, id).await.unwrap()[0].personal);
    assert_eq!(org::accept_invite(&db, id, &token).await.unwrap(), team.id);
    assert!(!store.is_invited(email).await.unwrap());

    // Joining by invitation still allows team management and inviting
    // existing accounts, but cannot open another registration.
    org::create(&db, id, "guest-team").await.unwrap();
    let guests = org::memberships(&db, id).await.unwrap().pop().unwrap();
    let next = "next@example.test";
    org::create_invite(&db, &guests, next, "member")
        .await
        .unwrap();
    assert!(!store.is_invited(next).await.unwrap());
    assert!(matches!(
        store
            .create_user(auth::types::NewAuthUser {
                sub: "next".into(),
                email: next.into(),
            })
            .await,
        Err(AuthError::Unauthorized(_))
    ));
    assert!(store.get_user_by_email(next).await.unwrap().is_none());
    let existing = org::create_invite(&db, &guests, "owner@example.test", "member")
        .await
        .unwrap();
    assert_eq!(
        org::accept_invite(&db, owner, &existing).await.unwrap(),
        guests.id
    );
    // A qualifying invitation for the same address still works.
    org::create_invite(&db, &team, next, "member")
        .await
        .unwrap();
    assert!(store.is_invited(next).await.unwrap());
}

#[sqlx::test]
async fn resending_invites_is_limited_across_teams_and_across_senders(pool: PgPool) {
    use crate::models::AppError;
    let db = Database::from_pool(pool.clone());
    let alice = seed_user(&db, "alice").await;
    let first = org::create(&db, alice, "first").await.unwrap();
    let second = org::create(&db, alice, "second").await.unwrap();
    let orgs = org::memberships(&db, alice).await.unwrap();
    let send = |org| org::create_invite(&db, org, "guest@example.test", "member");
    let team = org::resolve(&orgs, Some(first)).unwrap();
    let other = org::resolve(&orgs, Some(second)).unwrap();
    for _ in 0..10 {
        send(team).await.unwrap();
    }
    assert!(matches!(send(other).await, Err(AppError::LimitExceeded(_))));

    let bob = seed_user(&db, "bob").await;
    sqlx::query("INSERT INTO organization_members VALUES ($1,$2,'admin')")
        .bind(first)
        .bind(bob)
        .execute(&pool)
        .await
        .unwrap();
    let memberships = org::memberships(&db, bob).await.unwrap();
    let admin = org::resolve(&memberships, Some(first)).unwrap();
    let mut tx = pool.begin().await.unwrap();
    assert!(
        server::rate_limit::check_n(&mut tx, &format!("invite-org:{first}"), 30, 19)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    org::create_invite(&db, admin, "last@example.test", "member")
        .await
        .unwrap();
    assert!(matches!(
        org::create_invite(&db, admin, "over@example.test", "member").await,
        Err(AppError::LimitExceeded(_))
    ));
}

#[sqlx::test]
async fn team_slots_cover_concurrent_creations_and_incoming_transfers(pool: PgPool) {
    use crate::models::AppError;
    let db = Database::from_pool(pool.clone());
    let alice = seed_user(&db, "alice").await;
    let bob = seed_user(&db, "bob").await;
    let first = org::create(&db, alice, "first").await.unwrap();
    org::create(&db, alice, "second").await.unwrap();
    org::create(&db, bob, "bobs-team").await.unwrap();
    let team = org::memberships(&db, bob).await.unwrap().pop().unwrap();
    let invite = org::create_invite(&db, &team, "alice@example.test", "member")
        .await
        .unwrap();
    org::accept_invite(&db, alice, &invite).await.unwrap();
    let (a, b) = tokio::join!(
        org::create(&db, alice, "third"),
        org::create(&db, alice, "fourth")
    );
    assert_eq!(usize::from(a.is_ok()) + usize::from(b.is_ok()), 1);
    org::change_member(&db, &team, alice, org::Action::Transfer)
        .await
        .unwrap();
    let orgs = org::memberships(&db, alice).await.unwrap();
    let target = org::resolve(&orgs, Some(team.id)).unwrap();
    let id = pending_transfer(&db, target).await;
    let transfer = || org::decide_transfer(&db, target, id, Accept);
    assert!(matches!(transfer().await, Err(AppError::LimitExceeded(_))));
    org::delete(&db, org::resolve(&orgs, Some(first)).unwrap())
        .await
        .unwrap();
    assert!(matches!(
        org::create(&db, alice, "retry").await,
        Err(AppError::LimitExceeded(_))
    ));
    transfer().await.unwrap();
    sqlx::query("DELETE FROM rate_limits WHERE key LIKE 'org-create:%'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        org::create(&db, alice, "retry").await,
        Err(AppError::LimitExceeded(_))
    ));
}

#[sqlx::test]
async fn only_one_invite_signup_can_take_the_last_instance_slot(pool: PgPool) {
    use auth::{AuthUserStore, types::NewAuthUser};
    let db = Database::from_pool(pool.clone());
    let store = AppAuthUserStore::new(test_state(db.clone()));
    let mut tx = pool.begin().await.unwrap();
    assert!(
        server::rate_limit::check_n(&mut tx, "invite-signup", 30, 29)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    for name in ["one", "two"] {
        let user = seed_user(&db, name).await;
        org::create(&db, user, &format!("{name}-team"))
            .await
            .unwrap();
        let team = org::memberships(&db, user).await.unwrap().pop().unwrap();
        let email = format!("guest-{name}@example.test");
        org::create_invite(&db, &team, &email, "member")
            .await
            .unwrap();
        assert!(store.is_invited(&email).await.unwrap());
    }
    let register = |name| {
        store.create_user(NewAuthUser {
            sub: format!("guest-{name}"),
            email: format!("guest-{name}@example.test"),
        })
    };
    let (one, two) = tokio::join!(register("one"), register("two"));
    assert_ne!(one.is_ok(), two.is_ok());
    let refused = if one.is_ok() { "two" } else { "one" };
    let email = format!("guest-{refused}@example.test");
    assert!(!store.is_invited(&email).await.unwrap());
    assert!(store.get_user_by_email(&email).await.unwrap().is_none());

    let mut state = test_state(db);
    state.config.allowed_registration_emails.push(email.clone());
    let allowed = AppAuthUserStore::new(state);
    allowed
        .create_user(NewAuthUser {
            sub: "allowed".into(),
            email,
        })
        .await
        .unwrap();
    let joined: Vec<String> = sqlx::query_scalar("SELECT sub FROM users WHERE joined_via_invite")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(joined.len(), 1);
    assert!(joined[0].starts_with("guest-"));
}
