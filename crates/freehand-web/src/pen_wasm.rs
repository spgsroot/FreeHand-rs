//! The page's line to the Rust pen.
//!
//! `freehandPen(path)` accepts the `<path>` the drawings use and returns the page's `{ length, at(k) }`:
//! path data is read in Rust, and only path data this reader leaves to the browser is measured by
//! `getTotalLength`/`getPointAtLength`. `freehandOutline(d, step)` is the page's points-or-null helper.

use std::cell::RefCell;
use std::collections::HashMap;

use wasm_bindgen::prelude::*;
use web_sys::{Element, SvgGeometryElement, SvgPathElement};

use crate::pen::{Pen, STEP, outline};

thread_local! {
    static MADE: RefCell<HashMap<String, Pen>> = RefCell::new(HashMap::new());
}

/// The page's `PEN` object: `length` is a number and `at(k)` is path data.
#[wasm_bindgen]
pub struct PenHandle {
    pen: Pen,
}

#[wasm_bindgen]
impl PenHandle {
    #[wasm_bindgen(getter)]
    pub fn length(&self) -> f64 {
        self.pen.length()
    }

    pub fn at(&self, k: f64) -> String {
        self.pen.at(k)
    }
}

/// The page's `freehandPen(path, step = .5)`.
#[wasm_bindgen(js_name = freehandPen)]
pub fn freehand_pen(path: &Element, step: Option<f64>) -> Result<PenHandle, JsValue> {
    let step = step.unwrap_or(STEP);
    let whole = path.get_attribute("d").unwrap_or_default();
    let key = format!("{step} {whole}");
    if let Some(pen) = MADE.with(|made| made.borrow().get(&key).cloned()) {
        return Ok(PenHandle { pen });
    }
    let points = match outline(&whole, step) {
        Some(points) => points,
        None => slowly(path, step)?,
    };
    let pen = Pen::new(&points, &whole)
        .ok_or_else(|| JsValue::from_str("the path outline has no pen stroke"))?;
    MADE.with(|made| made.borrow_mut().insert(key, pen.clone()));
    Ok(PenHandle { pen })
}

/// The page's `freehandOutline(d, step)`: `[[x, y], …]`, or `null` for data the browser must measure.
#[wasm_bindgen(js_name = freehandOutline)]
pub fn freehand_outline(d: &str, step: Option<f64>) -> Option<js_sys::Array> {
    let points = outline(d, step.unwrap_or(STEP))?;
    let array = js_sys::Array::new_with_length(points.len() as u32);
    for (index, point) in points.iter().enumerate() {
        let pair = js_sys::Array::new_with_length(2);
        pair.set(0, JsValue::from_f64(point[0]));
        pair.set(1, JsValue::from_f64(point[1]));
        array.set(index as u32, pair.into());
    }
    Some(array)
}

/// The page's `slowly(path, step)`: the browser's own measure, used only when the path data is not the
/// absolute single-outline shape the reader accepts.
fn slowly(path: &Element, step: f64) -> Result<Vec<[f64; 2]>, JsValue> {
    let geometry = path
        .dyn_ref::<SvgPathElement>()
        .ok_or_else(|| JsValue::from_str("the pen needs an SVG path"))?
        .unchecked_ref::<SvgGeometryElement>();
    let total = geometry.get_total_length();
    if step <= 0.0 || !step.is_finite() || !total.is_finite() {
        return Err(JsValue::from_str("the path cannot be sampled"));
    }
    let count = ((total as f64 / step).ceil() as usize).max(8);
    let mut points = Vec::with_capacity(count);
    for index in 0..count {
        let point = geometry
            .get_point_at_length(index as f32 * total / count as f32)
            .map_err(|_| JsValue::from_str("the browser could not measure the path"))?;
        points.push([point.x() as f64, point.y() as f64]);
    }
    Ok(points)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pen_value_keeps_the_page_shape() {
        let points = outline("M0 0L10 0L10 10L0 10Z", STEP).unwrap();
        let pen = Pen::new(&points, "M0 0L10 0L10 10L0 10Z").unwrap();
        assert!(pen.length() > 0.0);
        assert_eq!(pen.at(1.0), "M0 0L10 0L10 10L0 10Z");
    }
}
