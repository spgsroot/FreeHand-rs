//! WebAssembly exports for the page-shell decisions in `app_ui`.

use wasm_bindgen::prelude::*;
use web_sys::DomRect;

use crate::app_ui;

#[wasm_bindgen]
pub fn app_project_layout(
    anchor: &DomRect,
    pop_width: f64,
    pop_height: f64,
    list_height: f64,
    viewport_width: f64,
    viewport_height: f64,
) -> String {
    let layout = app_ui::project_layout(
        anchor.left(),
        anchor.top(),
        anchor.width(),
        anchor.height(),
        pop_width,
        pop_height,
        list_height,
        viewport_width,
        viewport_height,
    );
    serde_json::json!({"left": layout.left, "top": layout.top, "below": layout.below,
        "maxHeight": layout.max_height, "originX": layout.origin_x})
    .to_string()
}

#[wasm_bindgen]
pub fn app_model_layout(
    anchor: &DomRect,
    pop_width: f64,
    pop_height: f64,
    list_height: f64,
    viewport_width: f64,
    viewport_height: f64,
) -> String {
    let layout = app_ui::model_layout(
        anchor.left(),
        anchor.top(),
        anchor.width(),
        anchor.height(),
        pop_width,
        pop_height,
        list_height,
        viewport_width,
        viewport_height,
    );
    serde_json::json!({"left": layout.left, "top": layout.top, "below": layout.below,
        "maxHeight": layout.max_height, "originX": layout.origin_x})
    .to_string()
}

#[wasm_bindgen]
pub fn app_find_starts(text: &str, query: &str) -> Vec<u32> {
    app_ui::find_starts(text, query)
}

#[wasm_bindgen]
pub fn app_find_step(at: i32, total: usize, by: i32) -> i32 {
    app_ui::find_step(at, total, by)
}

#[wasm_bindgen]
pub fn app_find_label(query: &str, at: i32, total: usize) -> String {
    app_ui::find_label(query, at, total)
}

#[wasm_bindgen]
pub fn app_preview_path_is_image(path: &str) -> bool {
    app_ui::preview_path_is_image(path)
}

#[wasm_bindgen]
pub fn app_preview_plan(
    data_json: &str,
    source: bool,
    loading: bool,
    error: &str,
    info_json: &str,
    pdf_controls: bool,
) -> Result<String, JsValue> {
    let data: Option<serde_json::Value> = serde_json::from_str(data_json).ok();
    let info: Option<serde_json::Value> = serde_json::from_str(info_json).ok();
    let plan = app_ui::preview_plan(
        data.as_ref(),
        source,
        loading,
        error,
        info.as_ref(),
        pdf_controls,
    );
    serde_json::to_string(&plan).map_err(|failure| JsValue::from_str(&failure.to_string()))
}
