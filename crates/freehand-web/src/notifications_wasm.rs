//! The wasm seam for notification routing.

use wasm_bindgen::prelude::*;

use crate::notifications::{Input, route};

#[wasm_bindgen]
pub fn notification_route(input_json: &str) -> String {
    let input: Input = serde_json::from_str(input_json).unwrap_or_default();
    serde_json::to_string(&route(&input)).unwrap_or_else(|_| "{}".to_owned())
}
