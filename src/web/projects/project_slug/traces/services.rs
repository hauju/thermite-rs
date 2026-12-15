//! The service map: the trace explorer's second view. It shares its rendering with the agent
//! reports, which can place the same panels beside model and cost data.
use crate::agent_report::SERVICE_PANELS;
use crate::web::ctx::{require_org, require_user};
use crate::web::projects::project_slug::agents;
use topcoat::{
    Result,
    context::Cx,
    router::{page, query_params},
    view::View,
};

#[query_params(error = bad_request)]
struct Selection {
    org: Option<i64>,
}

#[page]
async fn service_map(cx: &Cx) -> Result<impl View> {
    // A link opened under another organization says so, instead of reading as a missing project.
    match query_params::<Selection>(cx)?.org {
        Some(org) => require_org(cx, org).await?,
        None => require_user(cx).await?,
    };
    agents::render(cx, SERVICE_PANELS.to_vec(), true).await
}
