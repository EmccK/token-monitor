//! Glue for the hub shell: every routed request is dispatched by the shell
//! itself, mirroring the monolithic `handleRequest` in src/hub/server.js.

use std::collections::HashMap;

use axum::extract::Request;
use axum::response::Response;

pub async fn handle(_route: &str, _params: HashMap<String, String>, req: Request) -> Response {
    crate::hub::shell::handle(req).await
}
