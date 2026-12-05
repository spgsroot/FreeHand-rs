//! The welcome page's drawing, ported from `src/freehand/web/welcome-motion.js`.
//!
//! The page's own still images stay in place; the animation draws the film's mark and name over them,
//! hides the images with the page's `writing` class, and then removes only its own SVG, so what is left
//! is exactly the still page. A redraw while it plays continues from where the old page was rather than
//! starting over.

#[cfg(target_arch = "wasm32")]
pub use browser::start;

#[cfg(target_arch = "wasm32")]
mod browser {
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;
    use std::rc::Rc;

    use wasm_bindgen::prelude::*;
    use wasm_bindgen::{JsCast, closure::Closure};
    use wasm_bindgen_futures::spawn_local;
    use web_sys::{Document, Element, SvgElement, SvgGraphicsElement, Window};

    use crate::motion::{WELCOME, ink, io3, lerp, out3, seg};
    use crate::pen_wasm::freehand_pen;

    type Step = Box<dyn Fn(f64)>;
    type Wiper = Box<dyn Fn(f64, f64, f64, f64)>;

    thread_local! {
        static CACHE: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
        static PLAYING: Cell<Option<f64>> = const { Cell::new(None) };
        static MADE: Cell<u64> = const { Cell::new(0) };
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

    /// The page's `freehandWelcomeMotion(box)`: returns whether it started playing.
    #[wasm_bindgen(js_name = freehandWelcomeMotion)]
    pub fn start(box_: &Element) -> bool {
        let Ok(window) = window() else {
            return false;
        };
        let Ok(document) = document() else {
            return false;
        };
        let Some(root) = document.document_element() else {
            return false;
        };
        let webdriver = js_sys::Reflect::get(&window.navigator(), &JsValue::from_str("webdriver"))
            .ok()
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        let reduced = window
            .match_media("(prefers-reduced-motion: reduce)")
            .ok()
            .flatten()
            .is_some_and(|query| query.matches());
        let splashing = root.class_list().contains("splashing");
        let pen = js_sys::Reflect::get(&window, &JsValue::from_str("freehandPen"))
            .map(|value| value.is_function())
            .unwrap_or(false);
        if webdriver || reduced || splashing || !pen {
            return false;
        }
        let Ok(Some(brand)) = box_.query_selector(".welcome-brand") else {
            return false;
        };
        let tagline = box_.query_selector(".welcome-tagline").ok().flatten();
        let mut holders = vec![brand.clone()];
        if let Some(tagline) = &tagline {
            holders.push(tagline.clone());
        }
        for holder in &holders {
            let _ = holder.class_list().add_1("writing");
        }
        let over = Rc::new(Cell::new(false));
        let end = if tagline.is_some() {
            WELCOME.line.map(|line| line[1]).unwrap_or(3250.0)
        } else {
            WELCOME
                .word
                .get(1)
                .copied()
                .unwrap_or(2500.0)
                .max(WELCOME.still.map(|still| still[1]).unwrap_or(1900.0))
        };
        let settle_over = over.clone();
        let settle_holders = holders.clone();
        let fallback = Closure::once_into_js(move || {
            settle(&settle_over, &settle_holders);
        });
        let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(
            fallback.unchecked_ref(),
            (end + 4000.0) as i32,
        );
        let box_for_run = box_.clone();
        let holders_for_run = holders.clone();
        let over_for_run = over.clone();
        spawn_local(async move {
            let result = play(&box_for_run, &tagline, &holders_for_run, &over_for_run, end).await;
            if let Err(error) = result {
                web_sys::console::error_1(&JsValue::from_str(&format!(
                    "welcome motion: {error:?}"
                )));
                settle(&over_for_run, &holders_for_run);
            }
        });
        true
    }

    async fn play(
        box_: &Element,
        tagline: &Option<Element>,
        holders: &[Element],
        over: &Rc<Cell<bool>>,
        end: f64,
    ) -> Result<(), JsValue> {
        let logo_src = load("/splash.svg").await?;
        let still_src = load("/logo-on-light.svg").await?;
        let line_src = match tagline {
            Some(_) => Some(load("/welcome-tagline.svg").await?),
            None => None,
        };
        if over.get() || !box_.is_connected() {
            settle(over, holders);
            return Ok(());
        }
        let logo_mark = first_path_data(&still_src)
            .ok_or_else(|| JsValue::from_str("the logo has no mark path"))?;
        let document = document()?;
        let (logo_svg, logo_tag) = overlay(&document, &logo_src, &holders[0])?;
        let mut steps: Vec<Step> = vec![logo_step(logo_svg, logo_tag, &logo_mark, &document)?];
        if let (Some(tagline), Some(line_src)) = (tagline, line_src.as_deref()) {
            let (line_svg, line_tag) = overlay(&document, line_src, tagline)?;
            steps.push(lettering_step(line_svg, line_tag)?);
        }
        let steps = Rc::new(steps);
        let window = window()?;
        let at = now(&window);
        let start = PLAYING
            .get()
            .filter(|playing| at - playing < end)
            .unwrap_or(at);
        PLAYING.set(Some(start));
        frame(
            over.clone(),
            box_.clone(),
            holders.to_vec(),
            steps,
            end,
            start,
            at,
        );
        Ok(())
    }

    fn settle(over: &Rc<Cell<bool>>, holders: &[Element]) {
        if over.replace(true) {
            return;
        }
        for holder in holders {
            let _ = holder.class_list().remove_1("writing");
            if let Ok(Some(svg)) = holder.query_selector(":scope > .welcome-motion") {
                svg.remove();
            }
        }
    }

    fn frame(
        over: Rc<Cell<bool>>,
        box_: Element,
        holders: Vec<Element>,
        steps: Rc<Vec<Step>>,
        end: f64,
        start: f64,
        at: f64,
    ) {
        if over.get() {
            return;
        }
        if !box_.is_connected() {
            settle(&over, &holders);
            return;
        }
        let t = at - start;
        for step in steps.iter() {
            step(t);
        }
        if t >= end {
            settle(&over, &holders);
            return;
        }
        let Ok(window) = window() else {
            settle(&over, &holders);
            return;
        };
        let next_over = over.clone();
        let next_box = box_.clone();
        let next_holders = holders.clone();
        let next_steps = steps.clone();
        let callback = Closure::once_into_js(move |next_at: f64| {
            frame(
                next_over,
                next_box,
                next_holders,
                next_steps,
                end,
                start,
                next_at,
            );
        });
        let _ = window.request_animation_frame(callback.unchecked_ref());
    }

    async fn load(url: &str) -> Result<String, JsValue> {
        if let Some(cached) = CACHE.with(|cache| cache.borrow().get(url).cloned()) {
            return Ok(cached);
        }
        let text = fetch_text(url).await?;
        CACHE.with(|cache| {
            cache.borrow_mut().insert(url.to_owned(), text.clone());
        });
        Ok(text)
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

    fn overlay(
        document: &Document,
        source: &str,
        holder: &Element,
    ) -> Result<(Element, String), JsValue> {
        let made = MADE.with(|made| {
            let next = made.get() + 1;
            made.set(next);
            next
        });
        let tag = format!("fh-w{made}-");
        let processed = source
            .replace("fh-splash-", &tag)
            .replace("id=\"sg\"", &format!("id=\"{tag}sg\""))
            .replace("url(#sg)", &format!("url(#{tag}sg)"));
        let box_ = document.create_element("div")?;
        box_.set_inner_html(&processed);
        let svg = box_
            .query_selector("svg")?
            .ok_or_else(|| JsValue::from_str("the drawing has no svg"))?;
        svg.remove_attribute("role")?;
        svg.set_attribute("aria-hidden", "true")?;
        svg.set_attribute("class", "welcome-motion")?;
        holder.append_child(&svg)?;
        Ok((svg, tag))
    }

    fn first_path_data(source: &str) -> Option<String> {
        let start = source.find(" d=\"")? + 4;
        let end = source[start..].find('"')? + start;
        Some(source[start..end].to_owned())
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

    fn svg_element(document: &Document, tag: &str, id: &str) -> Result<Element, JsValue> {
        let element = document.create_element_ns(Some("http://www.w3.org/2000/svg"), tag)?;
        if !id.is_empty() {
            element.set_id(id);
        }
        Ok(element)
    }

    /// The page's `wiper`: a soft edge running from the left uncovers `node`.
    fn wiper(
        svg: &Element,
        tag: &str,
        node: &Element,
        x: f64,
        width: f64,
        from: f64,
        to: f64,
    ) -> Result<Wiper, JsValue> {
        let document = svg
            .owner_document()
            .ok_or_else(|| JsValue::from_str("the drawing has no document"))?;
        let defs = match svg.query_selector("defs")? {
            Some(defs) => defs,
            None => {
                let defs = svg_element(&document, "defs", "")?;
                svg.insert_before(&defs, svg.first_child().as_ref())?;
                defs
            }
        };
        let view = view_box(svg)?;
        let y = view[1] - 60.0;
        let height = view[3] + 120.0;
        let gradient = svg_element(&document, "linearGradient", &format!("{tag}wipe"))?;
        gradient.set_attribute("gradientUnits", "userSpaceOnUse")?;
        gradient.set_attribute("y1", "0")?;
        gradient.set_attribute("y2", "0")?;
        let start_stop = svg_element(&document, "stop", "")?;
        start_stop.set_attribute("offset", "0")?;
        start_stop.set_attribute("stop-color", "#fff")?;
        gradient.append_child(&start_stop)?;
        let end_stop = svg_element(&document, "stop", "")?;
        end_stop.set_attribute("offset", "1")?;
        end_stop.set_attribute("stop-color", "#fff")?;
        end_stop.set_attribute("stop-opacity", "0")?;
        gradient.append_child(&end_stop)?;
        defs.append_child(&gradient)?;
        let mask = svg_element(&document, "mask", &format!("{tag}mask"))?;
        mask.set_attribute("maskUnits", "userSpaceOnUse")?;
        mask.set_attribute("x", &format!("{x}"))?;
        mask.set_attribute("y", &format!("{y}"))?;
        mask.set_attribute("width", &format!("{width}"))?;
        mask.set_attribute("height", &format!("{height}"))?;
        let rect = svg_element(&document, "rect", "")?;
        rect.set_attribute("x", &format!("{x}"))?;
        rect.set_attribute("y", &format!("{y}"))?;
        rect.set_attribute("width", &format!("{width}"))?;
        rect.set_attribute("height", &format!("{height}"))?;
        rect.set_attribute("fill", &format!("url(#{tag}wipe)"))?;
        mask.append_child(&rect)?;
        defs.append_child(&mask)?;
        node.set_attribute("mask", &format!("url(#{tag}mask)"))?;
        let node = node.clone();
        Ok(Box::new(move |k: f64, fade: f64, soft: f64, slide: f64| {
            if let Some(svg) = node.dyn_ref::<SvgElement>() {
                let _ = svg.style().set_property("opacity", &format!("{fade:.3}"));
            }
            let _ = node.set_attribute(
                "transform",
                &format!("translate({:.2} 0)", (1.0 - k) * -slide),
            );
            let edge = lerp(from, to, k);
            let _ = gradient.set_attribute("x1", &format!("{:.1}", edge - soft));
            let _ = gradient.set_attribute("x2", &format!("{:.1}", edge));
        }))
    }

    fn logo_step(
        svg: Element,
        tag: String,
        logo_mark: &str,
        document: &Document,
    ) -> Result<Step, JsValue> {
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
        let first = mark_paths
            .first()
            .ok_or_else(|| JsValue::from_str("the mark has no path"))?;
        let pen = freehand_pen(first, None)?;
        let still_node = mark.clone_node_with_deep(true)?;
        let still = still_node
            .dyn_into::<Element>()
            .map_err(|_| JsValue::from_str("the still mark is not an element"))?;
        let still_paths = still.query_selector_all("path")?;
        for index in 0..still_paths.length() {
            if let Some(path) = still_paths
                .get(index)
                .and_then(|node| node.dyn_into::<Element>().ok())
            {
                let _ = path.set_attribute("d", logo_mark);
            }
        }
        still.set_attribute("class", "mark-still")?;
        if let Some(html) = still.dyn_ref::<SvgElement>() {
            let _ = html.style().set_property("opacity", "0");
        }
        mark.after_with_node_1(still.as_ref())?;
        let word_path = word
            .query_selector("path")?
            .ok_or_else(|| JsValue::from_str("the word has no path"))?;
        let name = wiper(&svg, &tag, &word, 150.0, 820.0, 205.0, 935.0)?;
        let (cx, cy) = match mark.unchecked_ref::<SvgGraphicsElement>().get_b_box() {
            Ok(box_) => (
                box_.x() as f64 + box_.width() as f64 / 2.0,
                box_.y() as f64 + box_.height() as f64 / 2.0,
            ),
            Err(_) => (0.0, 0.0),
        };
        let view = view_box(&svg)?;
        let dx = view[0] + view[2] / 2.0 - cx;
        let dy = 23.8;
        let dark = document
            .default_view()
            .ok_or_else(|| JsValue::from_str("the page has no window"))?
            .match_media("(prefers-color-scheme: dark)")?
            .ok_or_else(|| JsValue::from_str("the page cannot follow the system theme"))?;
        let root = document
            .document_element()
            .ok_or_else(|| JsValue::from_str("the page has no root"))?;
        let pen_k = Cell::new(-1.0);
        Ok(Box::new(move |t: f64| {
            let theme = root.get_attribute("data-theme");
            let colour = ink(theme.as_deref(), dark.matches());
            let _ = word_path.set_attribute("fill", colour);
            let _ = word_path.set_attribute("stroke", colour);
            let k = io3(seg(t, WELCOME.draw[0], WELCOME.draw[1]));
            if k != pen_k.get() {
                pen_k.set(k);
                let d = pen.at(k);
                for path in &mark_paths {
                    let _ = path.set_attribute("d", &d);
                }
            }
            let still_at = WELCOME.still.unwrap_or([1300.0, 1900.0]);
            if let Some(html) = still.dyn_ref::<SvgElement>() {
                let _ = html.style().set_property(
                    "opacity",
                    &format!("{:.3}", io3(seg(t, still_at[0], still_at[1]))),
                );
            }
            let shift = 1.0 - io3(seg(t, WELCOME.shift[0], WELCOME.shift[1]));
            let transform = format!(
                "translate({:.2} {:.2}) translate({cx} {cy}) scale({:.4}) translate({:.2} {:.2})",
                dx * shift,
                dy * shift,
                lerp(1.0, 1.34, shift),
                -cx,
                -cy
            );
            let _ = mark.set_attribute("transform", &transform);
            let _ = still.set_attribute("transform", &transform);
            let word_k = out3(seg(t, WELCOME.word[0], WELCOME.word[1]));
            let fade = seg(t, WELCOME.word[0], WELCOME.word[0] + 350.0);
            name(word_k, fade, 32.0, 23.0);
        }))
    }

    fn lettering_step(svg: Element, tag: String) -> Result<Step, JsValue> {
        let shape = svg
            .query_selector("path")?
            .ok_or_else(|| JsValue::from_str("the lettering has no path"))?;
        let view = view_box(&svg)?;
        let scale = view[2] / 904.75;
        let soft = 32.0 * scale * 1.6;
        let line = wiper(
            &svg,
            &tag,
            &shape,
            view[0] - 20.0,
            view[2] + soft + 40.0,
            view[0],
            view[0] + view[2] + soft,
        )?;
        let line_at = WELCOME.line.unwrap_or([2150.0, 3250.0]);
        Ok(Box::new(move |t: f64| {
            let k = out3(seg(t, line_at[0], line_at[1]));
            let fade = seg(t, line_at[0], line_at[0] + 350.0);
            line(k, fade, soft, 23.0 * scale);
        }))
    }
}
