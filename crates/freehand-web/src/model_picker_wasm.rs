//! The wasm seam for the model picker's row list.

use wasm_bindgen::prelude::*;

use crate::model_picker::{Input, rows};

#[wasm_bindgen]
pub fn model_rows(input_json: &str) -> String {
    let input: Input = serde_json::from_str(input_json).unwrap_or_default();
    serde_json::to_string(&rows(&input)).unwrap_or_else(|_| "[]".to_owned())
}
