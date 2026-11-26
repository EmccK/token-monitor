//! Glue for `GET /api/health`: mirrors the health block in src/hub/server.js.

use std::collections::HashMap;

use axum::extract::Request;
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::Value;

use crate::hub;
use crate::hub::timeutil;

pub async fn handle(_route: &str, _params: HashMap<String, String>, req: Request) -> Response {
    let req_headers = req.headers().clone();
    let body = hub::with(|hub| {
        let mut out = serde_json::Map::new();
        out.insert(String::from("ok"), Value::Bool(true));
        out.insert(String::from("role"), Value::String(String::from("hub")));
        out.insert(String::from("runtime"), Value::String(String::from("node-hub")));
        if let Some(deployment) = &hub.config.deployment {
            out.insert(String::from("deployment"), Value::String(deployment.clone()));
        }
        out.insert(String::from("version"), Value::from(hub.version));
        let build = hubbuildidentity_rs::port::current_hub_build(Value::String(String::from("node-hub")))
            .unwrap_or(Value::Null);
        out.insert(String::from("hubBuild"), build);
        out.insert(String::from("deviceCount"), Value::from(hub.devices.len() as u64));
        out.insert(String::from("secretRequired"), Value::Bool(!hub.config.secret.is_empty()));
        out.insert(String::from("now"), Value::String(timeutil::now_iso()));
        Value::Object(out)
    });
    hub::send_json(StatusCode::OK, &body, &req_headers, &[])
}
