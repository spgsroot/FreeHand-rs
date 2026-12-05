//! DOM rendering for the browser terminal: the page's `render()` from `src/freehand/web/terminal.js`.
//!
//! The screen model stays DOM-free; this module turns its runs into the line elements the page's CSS styles. A
//! line is one `div`, a run is a text node or a `span`, and terminal text is never parsed as HTML. A line keeps
//! its children while its runs are unchanged, and the view follows new output only when it was already near the
//! end.

use std::fmt::Write;

use crate::terminal::Run;

/// How close to the bottom, in pixels, the view still follows new output; the page's `render()` uses 30.
#[cfg(target_arch = "wasm32")]
const FOLLOW_THRESHOLD: i32 = 30;

/// A collision-free stand-in for the page's `JSON.stringify(runs)`, without a JSON dependency.
///
/// Length prefixes keep run boundaries unambiguous, so a cached line is redrawn exactly when its runs change.
fn line_key(runs: &[Run]) -> String {
    let mut key = String::new();
    for run in runs {
        write!(
            key,
            "{}:{}{}:{}{}",
            run.text.len(),
            run.text,
            run.style.len(),
            run.style,
            u8::from(run.cursor)
        )
        .expect("writing to a String cannot fail");
    }
    key
}

#[cfg(target_arch = "wasm32")]
pub use browser::render;

#[cfg(target_arch = "wasm32")]
mod browser {
    use super::{FOLLOW_THRESHOLD, line_key};
    use crate::terminal::{Run, Screen};
    use wasm_bindgen::{JsCast, JsValue};
    use web_sys::{Document, Element, HtmlElement, Node};

    /// The private element property the page keeps its last run list in.
    const KEY: &str = "_key";

    /// Draws `screen` into `node` and follows the end when `node` was within 30 pixels of it before the draw.
    ///
    /// `node` is the terminal scroller; its element children become one `div` per row. A browser exception
    /// surfaces as `Err`.
    pub fn render(screen: &Screen, node: &Element) -> Result<(), JsValue> {
        let at_end =
            node.scroll_height() - node.scroll_top() - node.client_height() < FOLLOW_THRESHOLD;
        let lines = screen.runs(true);
        while node.child_element_count() as usize > lines.len() {
            node.last_element_child()
                .ok_or_else(|| JsValue::from_str("line elements out of sync"))?
                .remove();
        }
        let document = node
            .owner_document()
            .ok_or_else(|| JsValue::from_str("terminal node has no document"))?;
        while (node.child_element_count() as usize) < lines.len() {
            node.append_child(document.create_element("div")?.as_ref())?;
        }
        let mut child = node.first_element_child();
        for runs in &lines {
            let div = child.ok_or_else(|| JsValue::from_str("line elements out of sync"))?;
            let key = line_key(runs);
            let cached = js_sys::Reflect::get(div.as_ref(), &JsValue::from_str(KEY))?;
            if cached.as_string().as_deref() != Some(key.as_str()) {
                let children = js_sys::Array::new();
                if runs.is_empty() {
                    children.push(document.create_text_node(" ").as_ref());
                } else {
                    for run in runs {
                        children.push(render_run(&document, run)?.as_ref());
                    }
                }
                div.replace_children_with_node(&children);
                js_sys::Reflect::set(
                    div.as_ref(),
                    &JsValue::from_str(KEY),
                    &JsValue::from_str(&key),
                )?;
            }
            child = div.next_element_sibling();
        }
        if at_end {
            node.set_scroll_top(node.scroll_height());
        }
        Ok(())
    }

    /// One run: a plain text node, or a `span` carrying the run's inline style and cursor class.
    fn render_run(document: &Document, run: &Run) -> Result<Node, JsValue> {
        if run.style.is_empty() && !run.cursor {
            return Ok(document.create_text_node(&run.text).into());
        }
        let span = document.create_element("span")?;
        span.set_text_content(Some(&run.text));
        if !run.style.is_empty() {
            span.dyn_ref::<HtmlElement>()
                .ok_or_else(|| JsValue::from_str("span is not an HTMLElement"))?
                .style()
                .set_css_text(&run.style);
        }
        if run.cursor {
            span.set_class_name("cursor");
        }
        Ok(span.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str, style: &str, cursor: bool) -> Run {
        Run {
            text: text.to_owned(),
            style: style.to_owned(),
            cursor,
        }
    }

    #[test]
    fn line_key_keeps_run_boundaries_and_the_cursor_distinct() {
        let joined = [run("ab", "", false), run("c", "", false)];
        let split = [run("a", "", false), run("bc", "", false)];
        assert_ne!(line_key(&joined), line_key(&split));
        assert_ne!(
            line_key(&joined),
            line_key(&[run("ab", "", true), run("c", "", false)])
        );
        assert_eq!(line_key(&[]), "");
    }
}

#[cfg(all(test, target_arch = "wasm32"))]
mod browser_tests {
    use super::*;
    use crate::terminal::Screen;
    use wasm_bindgen::JsCast;
    use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};
    use web_sys::{Document, Element, HtmlElement, Node};

    wasm_bindgen_test_configure!(run_in_browser);

    fn document() -> Document {
        web_sys::window().unwrap().document().unwrap()
    }

    fn host(document: &Document, style: &str) -> Element {
        let host = document.create_element("div").unwrap();
        host.set_attribute("style", style).unwrap();
        document.body().unwrap().append_child(&host).unwrap();
        host
    }

    fn last_line(host: &Element) -> Element {
        host.last_element_child().unwrap()
    }

    #[wasm_bindgen_test]
    fn render_writes_terminal_bytes_as_text_and_keeps_span_styles() {
        let document = document();
        let host = host(
            &document,
            "height:80px;width:300px;overflow:auto;white-space:pre",
        );
        let mut screen = Screen::new(3, 40);
        screen.write(
            "<img src=x onerror=alert(1)>\x1b[1;31m<b>bold</b>\x1b[0m\r\n\r\n",
            |_| {},
        );
        render(&screen, &host).unwrap();

        assert!(host.query_selector("img").unwrap().is_none());
        assert!(host.query_selector("script").unwrap().is_none());
        let first = host.first_element_child().unwrap();
        assert!(first.inner_html().starts_with("&lt;img"));
        assert_eq!(
            first.text_content().unwrap().trim_end(),
            "<img src=x onerror=alert(1)><b>bold</b>"
        );

        let styled = host
            .query_selector("span")
            .unwrap()
            .expect("a span for the styled run");
        let style = styled.unchecked_ref::<HtmlElement>().style();
        assert_eq!(style.get_property_value("font-weight").unwrap(), "700");
        assert_eq!(
            style.get_property_value("color").unwrap(),
            "rgb(205, 49, 49)"
        );

        let cursor = host
            .query_selector(".cursor")
            .unwrap()
            .expect("the cursor's span");
        assert_eq!(cursor.class_name(), "cursor");
        assert_eq!(cursor.text_content().unwrap(), " ");
        assert_eq!(host.child_element_count(), 3);
        assert_eq!(last_line(&host).text_content().unwrap().len(), 40);
        host.remove();
    }

    #[wasm_bindgen_test]
    fn render_keeps_line_nodes_and_children_until_the_runs_change() {
        let document = document();
        let host = host(
            &document,
            "height:80px;width:300px;overflow:auto;white-space:pre",
        );
        let mut screen = Screen::new(2, 20);
        screen.write("one", |_| {});
        render(&screen, &host).unwrap();
        let line: Element = host.first_element_child().unwrap();
        let text: Node = line.first_child().unwrap();

        render(&screen, &host).unwrap();
        let line_again = host.first_element_child().unwrap();
        assert!(line.is_same_node(Some(&line_again)));
        assert!(text.is_same_node(line_again.first_child().as_ref()));

        screen.write("X", |_| {});
        render(&screen, &host).unwrap();
        let changed = host.first_element_child().unwrap();
        assert!(line.is_same_node(Some(&changed)));
        assert!(!text.is_same_node(changed.first_child().as_ref()));
        host.remove();
    }

    #[wasm_bindgen_test]
    fn render_follows_the_end_only_when_already_near_it() {
        let document = document();
        let host = host(
            &document,
            "height:40px;width:120px;overflow:auto;white-space:pre",
        );
        let mut screen = Screen::new(20, 20);
        render(&screen, &host).unwrap();
        let end = host.scroll_height() - host.client_height();
        assert!(end > FOLLOW_THRESHOLD);

        host.set_scroll_top(0);
        screen.write("tail", |_| {});
        render(&screen, &host).unwrap();
        assert_eq!(host.scroll_top(), 0);

        host.set_scroll_top(end);
        screen.write("more", |_| {});
        render(&screen, &host).unwrap();
        assert_eq!(
            host.scroll_top(),
            host.scroll_height() - host.client_height()
        );
        host.remove();
    }
}
