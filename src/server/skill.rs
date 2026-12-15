//! Public, embedded operating guide. Only this file is exposed, never the host filesystem.
use std::sync::LazyLock;

use axum::{Json, Router, http::header, routing::get};
use rmcp::model::{Skill, SkillResource, SkillResources, sha256_digest};

pub const MARKDOWN: &str = include_str!("../../skills/thermite/SKILL.md");
pub const URI: &str = "skill://thermite/SKILL.md";
const PATH: &str = "/.well-known/agent-skills/thermite/SKILL.md";

pub static ENTRY: LazyLock<Skill> = LazyLock::new(|| {
    let (header, _) = MARKDOWN
        .strip_prefix("---\n")
        .and_then(|s| s.split_once("\n---\n"))
        .expect("embedded Thermite skill has frontmatter");
    Skill::new(
        URI,
        serde_yaml::from_str(header).expect("valid Thermite skill frontmatter"),
        SkillResources::Files(vec![SkillResource::from_bytes(URI, MARKDOWN.as_bytes())]),
    )
});

pub fn router() -> Router {
    let index = serde_json::json!({
        "$schema": "https://schemas.agentskills.io/discovery/0.2.0/schema.json",
        "skills": [{
            "name": ENTRY.frontmatter.name,
            "description": ENTRY.frontmatter.description,
            "type": "skill-md",
            "url": PATH,
            "digest": sha256_digest(MARKDOWN.as_bytes()),
        }]
    });
    Router::new()
        .route(
            "/.well-known/agent-skills/index.json",
            get(move || async move { Json(index) }),
        )
        .route(
            PATH,
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")],
                    MARKDOWN,
                )
            }),
        )
}
