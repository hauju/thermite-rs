use topcoat::{
    Result,
    context::Cx,
    router::{CatchAllSegments, module_param, page, path_param},
    view::{View, view},
};

use super::docs_document;

// Turns this module's URL segment into the rest of the path: /docs/{*doc_path}.
module_param!(*doc_path);

#[page]
async fn doc(cx: &Cx) -> Result<impl View> {
    let segments: CatchAllSegments<'_> = path_param::<DocPath>(cx);
    let path = segments.collect::<Vec<_>>().join("/");
    Ok(view! { docs_document(path: &path) })
}
