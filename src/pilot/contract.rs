//! Separately versioned, pilot-only HTTP contract.
use axum::Json;
use serde_json::Value;
use std::sync::LazyLock;

static DOCUMENT: LazyLock<Value> = LazyLock::new(|| {
    let mut spec: Value = serde_json::from_str(include_str!("openapi.json"))
        .expect("checked-in pilot OpenAPI is valid JSON");
    spec["info"]["version"] = env!("CARGO_PKG_VERSION").into();
    spec
});

pub(crate) async fn document() -> Json<&'static Value> {
    Json(&DOCUMENT)
}
