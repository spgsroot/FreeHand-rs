//! The opening animation, ported from `src/freehand/web/splash.js`.
//!
//! Once per tab the mark is drawn along its one pen stroke, the name is wiped in, and the finished logo
//! flies to the sidebar's logo. A click or a key jumps to the flight; reduced motion or automation skips it;
//! a nine-second timer removes the overlay whatever happens. The overlay is the page's own `#splash` shell
//! and the names stay in `splash.svg`; this module only drives it.

pub use crate::motion::{SPLASH, io3, out3, seg};

/// The per-tab key the page uses; a reload in the same tab goes straight to the app.
pub const KEY: &str = "freehand.splashed";

/// The page's grace period before it takes the overlay away.
pub const FALLBACK_MS: i32 = 9000;

#[cfg(target_arch = "wasm32")]
pub use browser::start;

#[cfg(target_arch = "wasm32")]
mod browser {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use wasm_bindgen::prelude::*;
    use wasm_bindgen::{JsCast, closure::Closure};
    use wasm_bindgen_futures::spawn_local;
    use web_sys::{
        Document, DomRect, Element, Event, EventTarget, HtmlElement, MediaQueryList, SvgElement,
        SvgGraphicsElement, Window,
    };

    use super::{FALLBACK_MS, KEY, SPLASH};
    use crate::motion::{ink, io3, out3, seg};
    use crate::pen::Pen;

    type Cell_ = Rc<RefCell<Option<State>>>;
    type Listener = (EventTarget, String, Closure<dyn FnMut(Event)>);

    struct State {
        overlay: Element,
        svg: Element,
        mark: Element,
        word: Element,
        mark_paths: Vec<Element>,
        word_path: Element,
        wipe: Element,
        pen: Pen,
        whole: String,
        cx: f64,
        cy: f64,
        dx: f64,
        dy: f64,
        dark: MediaQueryList,
        start: f64,
        measured: bool,
        from: Option<DomRect>,
        flight: Option<DomRect>,
        timeout: Rc<Cell<Option<i32>>>,
        raf: Option<i32>,
        listeners: Vec<Listener>,
    }

    fn window() -> Result<Window, JsValue> {
        web_sys::window().ok_or_else(|| JsValue::from_str("the page has no window"))
    }

    fn document() -> Result<Document, JsValue> {
        window()?
            .document()
            .ok_or_else(|| JsValue::from_str("the page has no document"))
    }

    fn now(window: &Window) -> f64 {
        window
            .performance()
            .map(|performance| performance.now())
            .unwrap_or(0.0)
    }

    /// The page's `splashStart`: returns whether this tab started the animation.
    #[wasm_bindgen(js_name = splashStart)]
    pub fn start() -> Result<bool, JsValue> {
        let window = window()?;
        if let Ok(Some(storage)) = window.session_storage() {
            if storage.get_item(KEY).ok().flatten().is_some() {
                return Ok(false);
            }
            let _ = storage.set_item(KEY, "1");
        }
        let navigator = window.navigator();
        let webdriver = js_sys::Reflect::get(&navigator, &JsValue::from_str("webdriver"))
            .ok()
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        let reduced = window
            .match_media("(prefers-reduced-motion: reduce)")
            .ok()
            .flatten()
            .is_some_and(|query| query.matches());
        if webdriver || reduced {
            return Ok(false);
        }

        let document = document()?;
        let root = document
            .document_element()
            .ok_or_else(|| JsValue::from_str("the page has no root"))?;
        let overlay = document.create_element("div")?;
        overlay.set_id("splash");
        overlay.set_attribute("aria-hidden", "true")?;
        let body = document
            .body()
            .ok_or_else(|| JsValue::from_str("the page has no body"))?;
        body.insert_before(&overlay, body.first_child().as_ref())?;
        if let Some(classes) = root.dyn_ref::<Element>() {
            let _ = classes.class_list().add_1("splashing");
        }

        let cell: Cell_ = Rc::new(RefCell::new(None));
        let timeout = Rc::new(Cell::new(None::<i32>));
        let fallback_overlay = overlay.clone();
        let strong = cell.clone();
        let fallback = Closure::once_into_js(move || {
            finish(&strong, Some(&fallback_overlay));
        });
        let id = window.set_timeout_with_callback_and_timeout_and_arguments_0(
            fallback.unchecked_ref(),
            FALLBACK_MS,
        )?;
        timeout.set(Some(id));

        let cell_for_fetch = cell.clone();
        let overlay_for_fetch = overlay.clone();
        let timeout_for_fetch = timeout.clone();
        spawn_local(async move {
            let result = fetch_text("/splash.svg").await;
            match result {
                Ok(source) => {
                    let setup = setup(
                        &cell_for_fetch,
                        &window,
                        &document,
                        &overlay_for_fetch,
                        &source,
                        timeout_for_fetch.clone(),
                    );
                    if let Err(error) = setup {
                        console_error(&format!("splash: {error:?}"));
                        finish(&cell_for_fetch, Some(&overlay_for_fetch));
                    }
                }
                Err(error) => {
                    console_error(&format!("splash: {error:?}"));
                    finish(&cell_for_fetch, Some(&overlay_for_fetch));
                }
            }
        });
        Ok(true)
    }

    fn console_error(message: &str) {
        web_sys::console::error_1(&JsValue::from_str(message));
    }

    async fn fetch_text(url: &str) -> Result<String, JsValue> {
        let window = window()?;
        let value = wasm_bindgen_futures::JsFuture::from(window.fetch_with_str(url)).await?;
        let ok = js_sys::Reflect::get(&value, &JsValue::from_str("ok"))?
            .as_bool()
            .unwrap_or(false);
        if !ok {
            return Err(JsValue::from_str("the drawing was not served"));
        }
        let text = js_sys::Reflect::get(&value, &JsValue::from_str("text"))?
            .dyn_into::<js_sys::Function>()?;
        let promise = text.call0(&value)?.dyn_into::<js_sys::Promise>()?;
        let result = wasm_bindgen_futures::JsFuture::from(promise).await?;
        result
            .as_string()
            .ok_or_else(|| JsValue::from_str("the drawing was not text"))
    }

    fn setup(
        cell: &Cell_,
        window: &Window,
        document: &Document,
        overlay: &Element,
        source: &str,
        timeout: Rc<Cell<Option<i32>>>,
    ) -> Result<(), JsValue> {
        overlay.set_inner_html(source);
        let svg = overlay
            .query_selector("svg")?
            .ok_or_else(|| JsValue::from_str("the drawing has no svg"))?;
        let mark = svg
            .query_selector(".mark")?
            .ok_or_else(|| JsValue::from_str("the drawing has no mark"))?;
        let word = svg
            .query_selector(".word")?
            .ok_or_else(|| JsValue::from_str("the drawing has no word"))?;
        let paths = mark.query_selector_all("path")?;
        let mut mark_paths = Vec::new();
        for index in 0..paths.length() {
            if let Some(path) = paths
                .get(index)
                .and_then(|node| node.dyn_into::<Element>().ok())
            {
                mark_paths.push(path);
            }
        }
        let word_path = word
            .query_selector("path")?
            .ok_or_else(|| JsValue::from_str("the word has no path"))?;
        let first = mark_paths
            .first()
            .ok_or_else(|| JsValue::from_str("the mark has no path"))?;
        let whole = first.get_attribute("d").unwrap_or_default();
        let pen = crate::pen::outline(&whole, crate::pen::STEP)
            .and_then(|points| Pen::new(&points, &whole))
            .ok_or_else(|| JsValue::from_str("the mark has no pen stroke"))?;
        let defs = match svg.query_selector("defs")? {
            Some(defs) => defs,
            None => {
                let defs =
                    document.create_element_ns(Some("http://www.w3.org/2000/svg"), "defs")?;
                svg.insert_before(&defs, svg.first_child().as_ref())?;
                defs
            }
        };
        let gradient = svg_element(document, "linearGradient", "fh-splash-wipe")?;
        gradient.set_attribute("gradientUnits", "userSpaceOnUse")?;
        gradient.set_attribute("y1", "0")?;
        gradient.set_attribute("y2", "0")?;
        let start_stop = svg_element(document, "stop", "")?;
        start_stop.set_attribute("offset", "0")?;
        start_stop.set_attribute("stop-color", "#fff")?;
        gradient.append_child(&start_stop)?;
        let end_stop = svg_element(document, "stop", "")?;
        end_stop.set_attribute("offset", "1")?;
        end_stop.set_attribute("stop-color", "#fff")?;
        end_stop.set_attribute("stop-opacity", "0")?;
        gradient.append_child(&end_stop)?;
        defs.append_child(&gradient)?;
        let mask = svg_element(document, "mask", "fh-splash-mask")?;
        mask.set_attribute("maskUnits", "userSpaceOnUse")?;
        mask.set_attribute("x", "150")?;
        mask.set_attribute("y", "-60")?;
        mask.set_attribute("width", "820")?;
        mask.set_attribute("height", "380")?;
        let rect = svg_element(document, "rect", "")?;
        rect.set_attribute("x", "150")?;
        rect.set_attribute("y", "-60")?;
        rect.set_attribute("width", "820")?;
        rect.set_attribute("height", "380")?;
        rect.set_attribute("fill", "url(#fh-splash-wipe)")?;
        mask.append_child(&rect)?;
        defs.append_child(&mask)?;
        word.set_attribute("mask", "url(#fh-splash-mask)")?;

        let (cx, cy) = match mark.unchecked_ref::<SvgGraphicsElement>().get_b_box() {
            Ok(box_) => (
                box_.x() as f64 + box_.width() as f64 / 2.0,
                box_.y() as f64 + box_.height() as f64 / 2.0,
            ),
            Err(_) => (0.0, 0.0),
        };
        let view = view_box(&svg)?;
        let dx = view[0] + view[2] / 2.0 - cx;
        let dark = window
            .match_media("(prefers-color-scheme: dark)")?
            .ok_or_else(|| JsValue::from_str("the page cannot follow the system theme"))?;

        let start = now(window);
        let state = State {
            overlay: overlay.clone(),
            svg: svg.clone(),
            mark,
            word,
            mark_paths,
            word_path,
            wipe: gradient,
            pen,
            whole,
            cx,
            cy,
            dx,
            dy: 23.8,
            dark,
            start,
            measured: false,
            from: None,
            flight: None,
            timeout,
            raf: None,
            listeners: Vec::new(),
        };
        *cell.borrow_mut() = Some(state);
        listen(cell, overlay.clone().unchecked_into(), "pointerdown")?;
        let target: EventTarget = window.clone().unchecked_into();
        listen(cell, target, "keydown")?;
        frame(cell, start);
        Ok(())
    }

    fn svg_element(document: &Document, tag: &str, id: &str) -> Result<Element, JsValue> {
        let element = document.create_element_ns(Some("http://www.w3.org/2000/svg"), tag)?;
        if !id.is_empty() {
            element.set_id(id);
        }
        Ok(element)
    }

    fn view_box(svg: &Element) -> Result<[f64; 4], JsValue> {
        let raw = svg
            .get_attribute("viewBox")
            .ok_or_else(|| JsValue::from_str("the drawing has no viewBox"))?;
        let values: Vec<f64> = raw
            .split(|ch: char| ch == ',' || ch.is_whitespace())
            .filter(|part| !part.is_empty())
            .filter_map(|part| part.parse().ok())
            .collect();
        if values.len() != 4 {
            return Err(JsValue::from_str("the drawing has a malformed viewBox"));
        }
        Ok([values[0], values[1], values[2], values[3]])
    }

    fn listen(cell: &Cell_, target: EventTarget, event: &str) -> Result<(), JsValue> {
        let strong = cell.clone();
        let callback = Closure::wrap(Box::new(move |_event: Event| {
            skip(&strong);
        }) as Box<dyn FnMut(Event)>);
        target.add_event_listener_with_callback(event, callback.as_ref().unchecked_ref())?;
        if let Some(state) = cell.borrow_mut().as_mut() {
            state.listeners.push((target, event.to_owned(), callback));
        }
        Ok(())
    }

    fn skip(cell: &Cell_) {
        let window = match window() {
            Ok(window) => window,
            Err(_) => return,
        };
        let at = now(&window);
        let flight = SPLASH.flight.unwrap_or([0.0, 0.0])[0];
        if let Some(state) = cell.borrow_mut().as_mut()
            && at - state.start < flight
        {
            state.start = at - flight;
        }
    }

    fn finish(cell: &Cell_, fallback: Option<&Element>) {
        let Some(mut state) = cell.borrow_mut().take() else {
            if let Some(overlay) = fallback {
                overlay.remove();
            }
            return;
        };
        for (target, event, callback) in state.listeners.drain(..) {
            let _ = target
                .remove_event_listener_with_callback(&event, callback.as_ref().unchecked_ref());
        }
        if let Ok(window) = window() {
            if let Some(id) = state.timeout.take() {
                window.clear_timeout_with_handle(id);
            }
            if let Some(id) = state.raf.take() {
                let _ = window.cancel_animation_frame(id);
            }
            if let Some(root) = window
                .document()
                .and_then(|document| document.document_element())
            {
                let _ = root.class_list().remove_1("splashing");
            }
        }
        state.overlay.remove();
    }

    fn frame(cell: &Cell_, at: f64) {
        let mut finished = false;
        {
            let mut guard = cell.borrow_mut();
            let Some(state) = guard.as_mut() else {
                return;
            };
            state.raf = None;
            let t = at - state.start;
            paint_ink(state);
            draw_mark(state, io3(seg(t, SPLASH.draw[0], SPLASH.draw[1])));
            let shift = 1.0 - io3(seg(t, SPLASH.shift[0], SPLASH.shift[1]));
            let _ = state.mark.set_attribute(
                "transform",
                &format!(
                    "translate({:.2} {:.2}) translate({:.2} {:.2}) scale({:.4}) \
                     translate({:.2} {:.2})",
                    state.dx * shift,
                    state.dy * shift,
                    state.cx,
                    state.cy,
                    crate::motion::lerp(1.0, 1.34, shift),
                    -state.cx,
                    -state.cy
                ),
            );
            let word_k = out3(seg(t, SPLASH.word[0], SPLASH.word[1]));
            if let Some(html) = state.word.dyn_ref::<SvgElement>() {
                let _ = html.style().set_property(
                    "opacity",
                    &format!("{:.3}", seg(t, SPLASH.word[0], SPLASH.word[0] + 400.0)),
                );
            }
            let _ = state.word.set_attribute(
                "transform",
                &format!("translate({:.2} 0)", (1.0 - word_k) * -23.0),
            );
            let edge = crate::motion::lerp(205.0, 935.0, word_k);
            let _ = state
                .wipe
                .set_attribute("x1", &format!("{:.1}", edge - 32.0));
            let _ = state.wipe.set_attribute("x2", &format!("{:.1}", edge));

            let move_at = SPLASH.flight.unwrap_or([f64::INFINITY; 2]);
            if t >= move_at[0] {
                if !state.measured {
                    state.measured = true;
                    state.from = Some(state.svg.get_bounding_client_rect());
                    state.flight = flight(state);
                    if let Some(html) = state.overlay.dyn_ref::<HtmlElement>() {
                        let _ = html.style().set_property("pointer-events", "none");
                    }
                }
                let k = io3(seg(t, move_at[0], move_at[1]));
                if let (Some(from), Some(to)) = (state.from.as_ref(), state.flight.as_ref()) {
                    let scale = crate::motion::lerp(1.0, to.width() / from.width(), k);
                    let x = crate::motion::lerp(0.0, to.left() - from.left(), k);
                    let y = crate::motion::lerp(0.0, to.top() - from.top(), k);
                    if let Some(svg) = state.svg.dyn_ref::<SvgElement>() {
                        let _ = svg.style().set_property(
                            "transform",
                            &format!("translate({x:.2}px,{y:.2}px) scale({scale:.5})"),
                        );
                    }
                } else if let Some(svg) = state.svg.dyn_ref::<SvgElement>() {
                    let _ = svg
                        .style()
                        .set_property("opacity", &format!("{:.3}", 1.0 - k));
                    let _ = svg.style().set_property(
                        "transform",
                        &format!("scale({:.4})", crate::motion::lerp(1.0, 0.94, k)),
                    );
                }
                let veil = (1.0 - out3(seg(t, move_at[0] + 50.0, move_at[1]))) * 100.0;
                if let Some(html) = state.overlay.dyn_ref::<HtmlElement>() {
                    let _ = html.style().set_property(
                        "background-color",
                        &format!("color-mix(in srgb, var(--bg) {veil:.1}%, transparent)"),
                    );
                }
                if t >= move_at[1] {
                    finished = true;
                }
            }
        }
        if finished {
            finish(cell, None);
        } else {
            schedule(cell);
        }
    }

    fn paint_ink(state: &State) {
        let theme = state
            .overlay
            .owner_document()
            .and_then(|document| document.document_element())
            .and_then(|root| root.get_attribute("data-theme"));
        let colour = ink(theme.as_deref(), state.dark.matches());
        let _ = state.word_path.set_attribute("fill", colour);
        let _ = state.word_path.set_attribute("stroke", colour);
    }

    fn draw_mark(state: &mut State, k: f64) {
        let d = if k < 1.0 {
            state.pen.at(k)
        } else {
            state.whole.clone()
        };
        for path in &state.mark_paths {
            let _ = path.set_attribute("d", &d);
        }
    }

    fn flight(state: &State) -> Option<DomRect> {
        let document = state.overlay.owner_document()?;
        let side = document.get_element_by_id("side")?;
        if side.get_attribute("aria-hidden").as_deref() == Some("true") {
            return None;
        }
        let images = side.query_selector_all(".logo img").ok()?;
        let mut img = None;
        for index in 0..images.length() {
            if let Some(node) = images
                .get(index)
                .and_then(|node| node.dyn_into::<Element>().ok())
                && node
                    .dyn_ref::<HtmlElement>()
                    .is_some_and(|html| html.offset_width() > 0)
            {
                img = Some(node);
                break;
            }
        }
        let to = img?.get_bounding_client_rect();
        let window = window().ok()?;
        let width = window.inner_width().ok()?.as_f64()?;
        let height = window.inner_height().ok()?.as_f64()?;
        let seen = to.width() > 0.0
            && to.right() > 0.0
            && to.left() < width
            && to.bottom() > 0.0
            && to.top() < height;
        if seen { Some(to) } else { None }
    }

    fn schedule(cell: &Cell_) {
        let Ok(window) = window() else {
            return;
        };
        let strong = cell.clone();
        let callback = Closure::once_into_js(move |at: f64| {
            frame(&strong, at);
        });
        if let Ok(id) = window.request_animation_frame(callback.unchecked_ref())
            && let Some(state) = cell.borrow_mut().as_mut()
        {
            state.raf = Some(id);
        }
    }
}
