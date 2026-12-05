//! Browser primitives shared by the page and the workbench.

use js_sys::{Error, JSON, Object, Reflect};
use wasm_bindgen::{JsCast, prelude::*};
use wasm_bindgen_futures::JsFuture;
use web_sys::{Document, Element, RequestInit, Response};

const GONE: &str =
    "Freehand's server cannot be reached. Is `freehand web` still running? What you typed is kept.";
const STALE: &str = "This page is from a server that has since restarted. Open the address `freehand web` printed \
                    (running it again prints it); what you typed is kept.";

fn tagged_error(message: &str, code: &str) -> JsValue {
    let error = Error::new(message);
    Reflect::set(&error, &JsValue::from_str("code"), &JsValue::from_str(code))
        .expect("a new Error accepts properties");
    error.into()
}

#[wasm_bindgen]
pub async fn app_request(path: String, body: JsValue) -> Result<JsValue, JsValue> {
    let encoded = (!body.is_undefined())
        .then(|| JSON::stringify(&body))
        .transpose()?;
    request_json(&path, encoded.as_ref().map(AsRef::as_ref)).await
}

pub(super) async fn request_json(path: &str, body: Option<&JsValue>) -> Result<JsValue, JsValue> {
    let options = RequestInit::new();
    if let Some(body) = body {
        let headers = web_sys::Headers::new()?;
        headers.set("Content-Type", "application/json")?;
        options.set_method("POST");
        options.set_headers_headers(&headers);
        options.set_body(body);
    }
    let window = web_sys::window().expect("the page has a window");
    let response: Response = JsFuture::from(window.fetch_with_str_and_init(path, &options))
        .await
        .map_err(|_| tagged_error(GONE, "gone"))?
        .unchecked_into();
    let status = response.status();
    let property = JsValue::from_str("error");
    let data = match JsFuture::from(response.json()?).await {
        Ok(data) => data,
        Err(_) => {
            let data = Object::new();
            Reflect::set(
                &data,
                &property,
                &JsValue::from_str(&format!("The server answered {status}.")),
            )?;
            data.into()
        }
    };
    if matches!(status, 401 | 403) {
        return Err(tagged_error(STALE, "stale"));
    }
    if response.ok() {
        return Ok(data);
    }
    let message = Reflect::get(&data, &property)?
        .as_string()
        .filter(|message| !message.is_empty());
    let error = Error::new(message.as_deref().unwrap_or("The request failed."));
    Object::<JsValue>::assign(error.unchecked_ref(), data.unchecked_ref());
    Reflect::set(
        &error,
        &JsValue::from_str("httpStatus"),
        &JsValue::from(status),
    )?;
    Err(error.into())
}

const SVG: &str = "http://www.w3.org/2000/svg";

fn document() -> Document {
    web_sys::window()
        .and_then(|window| window.document())
        .expect("the page has a document")
}

fn svg_node(document: &Document, name: &str, attrs: &[(&str, &str)]) -> Result<Element, JsValue> {
    let element = document.create_element_ns(Some(SVG), name)?;
    for (name, value) in attrs {
        element.set_attribute(name, value)?;
    }
    Ok(element)
}

#[wasm_bindgen]
pub fn app_icon(name: &str) -> Result<Element, JsValue> {
    let path = match name {
        "menu" => "M4 7h16M4 12h16M4 17h16",
        "more" => "M5 12h.01M12 12h.01M19 12h.01",
        "send" => "M12 19V5M5 12l7-7 7 7",
        "moreVertical" => "M12 5h.01M12 12h.01M12 19h.01",
        "overview" => "M5 4h14v16H5zM8 8h8M8 12h8M8 16h5",
        "stop" => "M8.5 8.5h7v7h-7z",
        "close" => "M6 6l12 12M18 6L6 18",
        "check" => "M5 12.5l4.5 4.5L19 7.5",
        "plus" => "M12 5v14M5 12h14",
        "search" => "M17.5 11a6.5 6.5 0 1 1-13 0 6.5 6.5 0 0 1 13 0zM20 20l-4.4-4.4",
        "chev" => "M9 6l6 6-6 6",
        "down" => "M7 10l5 5 5-5",
        "up" => "M7 14l5-5 5 5",
        "back" => "M15 6l-6 6 6 6",
        "external" => "M14 4h6v6M20 4l-9 9M18 14v6H4V6h6",
        "phone" => concat!(
            "M8.5 3h7A1.5 1.5 0 0 1 17 4.5v15a1.5 1.5 0 0 1-1.5 1.5h-7A1.5 1.5 0 0 1 7 19.5v-15",
            "A1.5 1.5 0 0 1 8.5 3zM11 18h2"
        ),
        "monitor" => "M4 5h16v11H4zM9 20h6M12 16v4",
        "sun" => concat!(
            "M12 16a4 4 0 1 0 0-8 4 4 0 0 0 0 8zM12 2.5v2M12 19.5v2M4.6 4.6L6 6M18 18l1.4 1.4",
            "M2.5 12h2M19.5 12h2M4.6 19.4L6 18M18 6l1.4-1.4"
        ),
        "moon" => "M20 14.5A8 8 0 0 1 9.5 4a8 8 0 1 0 10.5 10.5z",
        "globe" => concat!(
            "M12 21a9 9 0 1 0 0-18 9 9 0 0 0 0 18zM3.5 9h17M3.5 15h17M12 3c2.4 2.5 3.6 5.5 3.6 9",
            "s-1.2 6.5-3.6 9c-2.4-2.5-3.6-5.5-3.6-9S9.6 5.5 12 3z"
        ),
        "trash" => "M4 7h16M10 11v6M14 11v6M6 7l1 13h10l1-13M9 7V4h6v3",
        "pencil" => "M4 20l4.5-1 10-10a2.1 2.1 0 0 0-3-3l-10 10L4 20zM14 7l3 3",
        "copy" => "M9 9h10v10H9zM5 15V5h10",
        "rewind" => "M4.5 9.5A8 8 0 1 1 6 16.5M4 4.5v5h5",
        "branch" => concat!(
            "M6 4v10M6 20a2.5 2.5 0 1 0 0-5 2.5 2.5 0 0 0 0 5zM18 9.5a2.5 2.5 0 1 0 0-5",
            " 2.5 2.5 0 0 0 0 5zM18 9.5c0 5-6 4-11 7"
        ),
        "pin" => "M9 4h6M10 4v5.5L7 13h10l-3-3.5V4M12 13v7",
        "side" => "M4 5h16v14H4zM9.5 5v14",
        "file" => "M7 3h7l4 4v14H7zM14 3v4h4",
        "folder" => "M3 7V5h6l2 2h10v12H3z",
        "folderOpen" => "M3 20V5h6l2 2h8v3M3 20l3-10h15l-3 10z",
        "refresh" => "M20 5v5h-5M20 10a8 8 0 1 0-1 7",
        "terminal" => "M3 5h18v14H3zM6 9l3 3-3 3M12 15h5",
        "play" => "M8 5.5v13l10.5-6.5z",
        "panel" => "M4 5h16v14H4zM14.5 5v14",
        "code" => "M8.5 7.5L4 12l4.5 4.5M15.5 7.5L20 12l-4.5 4.5",
        "gitbranch" => concat!(
            "M6.5 3.5v10.5M6.5 20.5a2.5 2.5 0 1 0 0-5 2.5 2.5 0 0 0 0 5z",
            "M17.5 8.5a2.5 2.5 0 1 0 0-5 2.5 2.5 0 0 0 0 5zM17.5 8.5a8.5 8.5 0 0 1-8.6 8.4"
        ),
        "gear" => concat!(
            "M10.2 5.3L10.6 2.9h2.8l.4 2.4L15.5 6l1.9-1.4 2 2L18 8.5l.7 1.7 2.4.4v2.8l-2.4.4-.7 1.7",
            " 1.4 1.9-2 2L15.5 18l-1.7.7-.4 2.4h-2.8l-.4-2.4L8.5 18l-1.9 1.4-2-2L6 15.5l-.7-1.7-2.4-.4v-2.8",
            "l2.4-.4.7-1.7-1.4-1.9 2-2L8.5 6zM15 12a3 3 0 1 1-6 0 3 3 0 0 1 6 0z"
        ),
        "star" => "M12 3.8l2.5 5.1 5.6.8-4.05 3.95.95 5.6L12 16.6l-5 2.65.95-5.6L3.9 9.7l5.6-.8z",
        "git" => "M12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6zM3 12h6M15 12h6",
        "inbox" => "M4 13h4.5l1.5 2.5h4l1.5-2.5H20M4 13l2.5-8h11L20 13v6H4z",
        "activity" => "M3 12h4l3-7 4 14 3-7h4",
        "prompt" => "M5 7.5l4.5 4.5L5 16.5M12 17h7",
        "columns" => "M4 5h16v14H4zM12 5v14",
        "wrap" => "M4 6h16M4 12h12.5a3 3 0 0 1 0 6H13M15 16l-2 2 2 2M4 18h5",
        "checkCircle" => "M12 21a9 9 0 1 0 0-18 9 9 0 0 0 0 18zM8.5 12.5l2.5 2.5 4.5-5",
        _ => "undefined",
    };
    let document = document();
    let icon = svg_node(
        &document,
        "svg",
        &[
            ("viewBox", "0 0 24 24"),
            ("class", "i"),
            ("aria-hidden", "true"),
        ],
    )?;
    let path = svg_node(&document, "path", &[("d", path)])?;
    if matches!(name, "more" | "moreVertical") {
        path.set_attribute("stroke-width", "2.6")?;
    }
    icon.append_child(&path)?;
    Ok(icon)
}

#[wasm_bindgen]
pub fn app_activity_glyph() -> Result<Element, JsValue> {
    let document = document();
    let icon = app_icon("activity")?;
    let gradient = svg_node(
        &document,
        "linearGradient",
        &[
            ("id", "activity-flow"),
            ("gradientUnits", "userSpaceOnUse"),
            ("spreadMethod", "reflect"),
            ("x1", "3"),
            ("y1", "0"),
            ("x2", "21"),
            ("y2", "0"),
        ],
    )?;
    let colors = [
        "#ffc42e", "#ff8a2a", "#ff4a4a", "#ff4d8d", "#d43dd0", "#7a4dff", "#3a78ff", "#22c3f3",
    ];
    for (index, color) in colors.iter().enumerate() {
        let offset = (index as f64 / (colors.len() - 1) as f64).to_string();
        let stop = svg_node(
            &document,
            "stop",
            &[("offset", &offset), ("stop-color", color)],
        )?;
        gradient.append_child(&stop)?;
    }
    let window = web_sys::window().expect("the page has a window");
    if !window
        .match_media("(prefers-reduced-motion: reduce)")?
        .is_some_and(|query| query.matches())
    {
        let animation = svg_node(
            &document,
            "animateTransform",
            &[
                ("attributeName", "gradientTransform"),
                ("type", "translate"),
                ("from", "0 0"),
                ("to", "36 0"),
                ("dur", "4s"),
                ("repeatCount", "indefinite"),
            ],
        )?;
        gradient.append_child(&animation)?;
    }
    let defs = svg_node(&document, "defs", &[])?;
    defs.append_child(&gradient)?;
    icon.insert_before(&defs, icon.first_child().as_ref())?;
    Ok(icon)
}
