//! Real-Chrome proof for the Rust pen: its points lie on the same outline the browser measures, and
//! path data it leaves to the browser still produces the page's stroke.

#![cfg(target_arch = "wasm32")]

use freehand_web::pen_wasm::{freehand_outline, freehand_pen};
use wasm_bindgen::JsCast;
use wasm_bindgen_test::*;
use web_sys::{Document, Element, SvgGeometryElement, SvgPathElement};

wasm_bindgen_test_configure!(run_in_browser);

const SPLASH: &str = include_str!("../../../src/freehand/web/splash.svg");
const HAND: &str = include_str!("../../../src/freehand/web/welcome-tagline.svg");

fn document() -> Document {
    web_sys::window().unwrap().document().unwrap()
}

fn first_data(source: &str) -> String {
    let start = source.find(" d=\"").expect("a d attribute") + 4;
    let end = source[start..].find('"').expect("the attribute ends") + start;
    source[start..end].to_owned()
}

fn mount(source: &str) -> Vec<Element> {
    let document = document();
    let svg = document
        .create_element_ns(Some("http://www.w3.org/2000/svg"), "svg")
        .unwrap();
    document.body().unwrap().append_child(&svg).unwrap();
    let mut paths = Vec::new();
    let hand = first_data(source);
    let outlines: Vec<String> = if source == HAND {
        hand.match_indices('M')
            .map(|(start, _)| hand[start..].to_owned())
            .collect::<Vec<_>>()
            .into_iter()
            .map(
                |piece| match piece.find('M').and_then(|_| piece[1..].find('M')) {
                    Some(end) => piece[..end + 1].to_owned(),
                    None => piece,
                },
            )
            .collect()
    } else {
        vec![hand]
    };
    for data in outlines {
        let path = document
            .create_element_ns(Some("http://www.w3.org/2000/svg"), "path")
            .unwrap();
        path.set_attribute("d", &data).unwrap();
        svg.append_child(&path).unwrap();
        paths.push(path);
    }
    paths
}

fn worst_distance(points: &js_sys::Array, path: &Element) -> f64 {
    let geometry = path
        .dyn_ref::<SvgPathElement>()
        .unwrap()
        .unchecked_ref::<SvgGeometryElement>();
    let total = geometry.get_total_length() as f64;
    let count = points.length() as f64;
    let mut worst: f64 = 0.0;
    for index in 0..points.length() {
        let pair = points.get(index).dyn_into::<js_sys::Array>().unwrap();
        let point = geometry
            .get_point_at_length((index as f64 * total / count) as f32)
            .expect("the browser measures the path");
        let dx = point.x() as f64 - pair.get(0).as_f64().unwrap();
        let dy = point.y() as f64 - pair.get(1).as_f64().unwrap();
        worst = worst.max(dx.hypot(dy));
    }
    worst
}

#[wasm_bindgen_test]
fn the_rust_outline_lies_on_the_browsers_outline_for_the_real_drawings() {
    for source in [SPLASH, HAND] {
        let paths = mount(source);
        assert_eq!(paths.len(), if source == HAND { 44 } else { 1 });
        for path in &paths {
            let data = path.get_attribute("d").unwrap();
            let points = freehand_outline(&data, Some(0.5)).expect("the drawing's own data parses");
            let worst = worst_distance(&points, path);
            assert!(worst < 0.5, "{data}: worst {worst}");
        }
        for path in &paths {
            path.parent_element().unwrap().remove();
        }
    }
}

#[wasm_bindgen_test]
fn a_path_the_reader_leaves_to_the_browser_still_makes_the_pages_stroke() {
    let document = document();
    let svg = document
        .create_element_ns(Some("http://www.w3.org/2000/svg"), "svg")
        .unwrap();
    document.body().unwrap().append_child(&svg).unwrap();
    let path = document
        .create_element_ns(Some("http://www.w3.org/2000/svg"), "path")
        .unwrap();
    let data = "M0 0l10 0l0 10z";
    path.set_attribute("d", data).unwrap();
    svg.append_child(&path).unwrap();
    let pen = freehand_pen(&path, None).expect("the browser measures the fallback");
    assert!(pen.length() > 0.0);
    assert_eq!(pen.at(1.0), data);
    assert!(pen.at(0.5).starts_with('M'));
    let again = freehand_pen(&path, None).unwrap();
    assert!((again.length() - pen.length()).abs() < f64::EPSILON);
    svg.remove();
}

#[wasm_bindgen_test]
fn invalid_path_data_reports_an_error_instead_of_a_bad_stroke() {
    let document = document();
    let svg = document
        .create_element_ns(Some("http://www.w3.org/2000/svg"), "svg")
        .unwrap();
    document.body().unwrap().append_child(&svg).unwrap();
    let path = document
        .create_element_ns(Some("http://www.w3.org/2000/svg"), "path")
        .unwrap();
    path.set_attribute("d", "M0 0").unwrap();
    svg.append_child(&path).unwrap();
    let pen = freehand_pen(&path, Some(0.5)).expect("a zero-length path still has a stroke");
    assert_eq!(pen.length(), 0.0);
    assert_eq!(pen.at(1.0), "M0 0");
    assert!(freehand_outline("", Some(0.5)).is_none());
    svg.remove();
}
