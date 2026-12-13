//! Every page, rendered on the server by Topcoat. The axum stack in `server::router` wraps this
//! router, so handlers here see the same tower-sessions session as the auth, OAuth and MCP
//! routes. The module tree is the URL tree: `web/projects.rs` serves `/projects`.

mod about;
mod analytics;
mod components;
mod ctx;
mod dashboard;
pub(crate) mod docs;
mod home;
mod issues;
mod jump;
mod legal;
pub(crate) mod login;
pub(crate) mod meta;
mod playground;
mod pricing;
pub(crate) mod projects;
mod settings;
mod site;
mod ui;

use topcoat::context::Cx;
use topcoat::{
    Result,
    asset::{AssetBundle, RouterBuilderAssetExt},
    router::{
        Router, RouterBuilderDiscoverExt, Slot, StatusCode, error::NotFoundError, layout,
        module_router, not_found,
    },
    runtime::RuntimeLayer,
    view::{View, error_boundary, view},
};

// Lucide icons as `lucide::NAME` constants (vendored in `icons/`), visible to every page
// module. Render with `icon(data: lucide::INBOX)`; it is `1em` square, so size it with text
// classes.
topcoat::icon::iconify::include!("lucide");

pub fn router() -> Router {
    module_router!()
        .discover()
        .assets(AssetBundle::load().expect("Asset bundle; run `topcoat asset bundle`"))
        // After the app's own layers: the runtime turns reruns into GETs.
        .layer(RuntimeLayer::new())
        .build()
}

// URLs nothing else serves become a NotFoundError, rendered by `root`.
not_found!("/");

#[layout]
async fn root(cx: &Cx, slot: Slot<'_>) -> Result<impl View> {
    Ok(view! {
        error_boundary(
            fallback: |error| {
                if error.downcast_ref::<NotFoundError>().is_none() {
                    return Err(error);
                }
                Ok(
                    view! {
                        (StatusCode::NOT_FOUND)
                        ui::not_found_page()
                    },
                )
            },
            (slot)
        )
    })
}
