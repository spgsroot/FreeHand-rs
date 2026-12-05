//! The page's server-event and composer adapter: one server event in, the transcript, the composer,
//! the timeline rail and the page's controls out.
//!
//! The page keeps the DOM and its own state; [`PageEvents`] and [`PageTimeline`] are the Wasm seam
//! that reads the event fields, applies the finished-turn and external-turn rules, and binds the
//! rail's pointer, keyboard and focus behaviour. `native.js` is only the bridge through which the
//! temporarily classic `app.js` lends its state and callbacks.

/// The page's `ENDINGS`: the sentence a turn's status earns when it has no summary.
pub fn ending(status: &str) -> Option<&'static str> {
    Some(match status {
        "interrupted" => "Stopped",
        "stopped_refusal" => {
            "The provider's safety classifier stopped this response; nothing from it was kept."
        }
        "context_full" => "The conversation no longer fits the model's context window.",
        "stopped_usage_limit" => "Usage limit reached.",
        "stopped_max_turns" => "Stopped at the limit of model calls for one turn.",
        "stopped_max_cost" => "Stopped at this session's cost limit.",
        _ => return None,
    })
}

/// The text a finished turn announces and notifies with; an empty string means a good reply.
pub fn turn_text(status: &str, summary: &str) -> String {
    if matches!(status, "replied" | "done") {
        return String::new();
    }
    if !summary.is_empty() {
        return summary.to_owned();
    }
    ending(status)
        .map(str::to_owned)
        .unwrap_or_else(|| "The turn failed.".to_owned())
}

/// The notice a shell line opens with, clipped as the page clipped it.
pub fn shell_notice(command: &str) -> String {
    let first = command.split('\n').next().unwrap_or("");
    let clipped: String = first.chars().take(80).collect();
    format!("Running {clipped} in your shell · Esc stops it")
}

/// The type in a pending attachment's data URL: the name's own png/jpeg/gif/webp, else png.
pub fn pending_image_type(name: &str) -> &'static str {
    let Some((_, extension)) = name.rsplit_once('.') else {
        return "png";
    };
    if extension.is_empty() || !extension.chars().all(|ch| ch.is_ascii_alphanumeric()) {
        return "png";
    }
    match extension.to_ascii_lowercase().as_str() {
        "png" => "png",
        "jpeg" => "jpeg",
        "gif" => "gif",
        "webp" => "webp",
        _ => "png",
    }
}

/// The page's `clipTitle`: the first line, trimmed, at most 80 characters, one ellipsis.
pub fn clip_title(text: &str) -> String {
    const LIMIT: usize = 80;
    let line = text.trim().split('\n').next().unwrap_or("");
    if line.chars().count() <= LIMIT {
        return line.to_owned();
    }
    let cut: String = line.chars().take(LIMIT - 1).collect();
    let base = cut
        .rfind(' ')
        .filter(|space| *space > LIMIT / 2)
        .map_or(cut.as_str(), |space| &cut[..space]);
    format!(
        "{}…",
        base.trim_end_matches(|ch: char| ch.is_whitespace() || ",.;:!?-".contains(ch))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_without_a_summary_uses_the_status_sentence() {
        assert_eq!(turn_text("replied", "ignored"), "");
        assert_eq!(turn_text("done", ""), "");
        assert_eq!(turn_text("interrupted", ""), "Stopped");
        assert_eq!(turn_text("context_full", "too big"), "too big");
        assert_eq!(
            turn_text("mystery", ""),
            "The turn failed.",
            "an unknown status keeps the page's fallback"
        );
        assert_eq!(
            ending("stopped_refusal"),
            Some(
                "The provider's safety classifier stopped this response; nothing from it was kept."
            )
        );
    }

    #[test]
    fn the_shell_notice_has_one_line_and_at_most_eighty_characters_of_it() {
        assert_eq!(
            shell_notice("ls -la\nsecond"),
            "Running ls -la in your shell · Esc stops it"
        );
        let long = "x".repeat(100);
        let notice = shell_notice(&format!(" {long}"));
        assert!(!notice.contains('\n'));
        assert_eq!(
            notice.matches('x').count(),
            79,
            "a leading space is kept as written"
        );
    }

    #[test]
    fn a_pending_image_keeps_only_the_four_types_the_page_shows() {
        assert_eq!(pending_image_type("shot.PNG"), "png");
        assert_eq!(pending_image_type("photo.jpeg"), "jpeg");
        assert_eq!(pending_image_type("anim.gif"), "gif");
        assert_eq!(pending_image_type("still.webp"), "webp");
        assert_eq!(pending_image_type("scan.svg"), "png");
        assert_eq!(pending_image_type("no-extension"), "png");
    }

    #[test]
    fn the_title_clip_trims_the_line_and_avoids_a_dangling_word() {
        assert_eq!(clip_title("  plain title\nbody"), "plain title");
        let title = format!("{} tail", "word ".repeat(20));
        let clipped = clip_title(&title);
        assert!(clipped.ends_with('…'));
        assert!(clipped.chars().count() <= 80);
        assert!(!clipped.contains("… "));
    }
}

#[cfg(target_arch = "wasm32")]
pub use browser::{PageEvents, PageTimeline};

#[cfg(target_arch = "wasm32")]
mod browser {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use js_sys::{Array, Date, Function, Object, Promise, Reflect, Set};
    use wasm_bindgen::{JsCast, JsValue, prelude::*, throw_val};
    use wasm_bindgen_futures::{JsFuture, future_to_promise};
    use web_sys::{
        Document, Element, Event, EventTarget, FocusOptions, HtmlElement, HtmlTextAreaElement,
        KeyboardEvent, MutationObserver, MutationObserverInit, MutationRecord, Node,
        ResizeObserver, Window,
    };

    use super::{clip_title, pending_image_type, shell_notice, turn_text};
    use crate::app_shell_wasm::app_request;
    use crate::composer::Composer;
    use crate::conversation::TimelineRail;
    use crate::transcript_wasm::Transcript;

    fn document() -> Document {
        web_sys::window()
            .and_then(|window| window.document())
            .expect("the page has a document")
    }

    fn window() -> Window {
        web_sys::window().expect("the page has a window")
    }

    fn value<T: AsRef<JsValue>>(source: &T) -> JsValue {
        source.as_ref().clone()
    }

    fn prop(object: &JsValue, name: &str) -> Result<JsValue, JsValue> {
        Reflect::get(object, &JsValue::from_str(name))
    }

    fn set(object: &JsValue, name: &str, value: &JsValue) -> Result<(), JsValue> {
        Reflect::set(object, &JsValue::from_str(name), value)?;
        Ok(())
    }

    fn call(target: &JsValue, name: &str, args: &[JsValue]) -> Result<JsValue, JsValue> {
        let function = Reflect::get(target, &JsValue::from_str(name))?
            .dyn_into::<Function>()
            .map_err(|_| JsValue::from_str(&format!("{name} is not a function")))?;
        let list = Array::new();
        for arg in args {
            list.push(arg);
        }
        function.apply(target, &list)
    }

    /// `loadOverview().catch(() => {})`: the page ignored the failure, so the adapter does too.
    fn quiet(result: JsValue) {
        if let Ok(promise) = result.dyn_into::<Promise>()
            && let Ok(catch) = Reflect::get(&promise, &JsValue::from_str("catch"))
                .and_then(|function| function.dyn_into::<Function>())
        {
            // A Closure, not new Function: the page's CSP has no unsafe-eval.
            let noop = Closure::<dyn FnMut(JsValue)>::once_into_js(|_: JsValue| ());
            let _ = catch.call1(&promise, &noop);
        }
    }

    fn copied(source: &JsValue) -> Object {
        let target = Object::new();
        if source.is_object() {
            Object::assign(&target, source.unchecked_ref::<Object>());
        }
        target
    }

    fn array_len(source: &JsValue) -> usize {
        if Array::is_array(source) {
            source.unchecked_ref::<Array>().length() as usize
        } else {
            0
        }
    }

    fn strings(source: &JsValue) -> Vec<String> {
        if !Array::is_array(source) {
            return Vec::new();
        }
        let list = source.unchecked_ref::<Array>();
        let mut texts = Vec::with_capacity(list.length() as usize);
        for index in 0..list.length() {
            if let Some(text) = list.get(index).as_string() {
                texts.push(text);
            }
        }
        texts
    }

    fn element_target(event: &Event) -> Option<Element> {
        event.target()?.dyn_into::<Element>().ok()
    }

    fn active_is(node: &Element) -> bool {
        document()
            .active_element()
            .is_some_and(|active| active.is_same_node(Some(node.unchecked_ref::<Node>())))
    }

    fn contains(parent: &Element, child: &Element) -> bool {
        parent.is_same_node(Some(child.unchecked_ref::<Node>()))
            || parent.contains(Some(child.unchecked_ref::<Node>()))
    }

    /// One DOM listener kept alive beside its target so dropping the adapter removes it.
    struct Listener {
        target: EventTarget,
        event: &'static str,
        callback: Closure<dyn FnMut(Event)>,
        capture: bool,
    }

    impl Listener {
        fn add(
            target: &EventTarget,
            event: &'static str,
            capture: bool,
            callback: impl FnMut(Event) + 'static,
            listeners: &mut Vec<Listener>,
        ) -> Result<(), JsValue> {
            let callback = Closure::<dyn FnMut(Event)>::new(callback);
            target.add_event_listener_with_callback_and_bool(
                event,
                callback.as_ref().unchecked_ref(),
                capture,
            )?;
            listeners.push(Listener {
                target: target.clone(),
                event,
                callback,
                capture,
            });
            Ok(())
        }
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            let _ = self.target.remove_event_listener_with_callback_and_bool(
                self.event,
                self.callback.as_ref().unchecked_ref(),
                self.capture,
            );
        }
    }

    /// The page state and callbacks `PageEvents` borrows until `app.js` is itself Wasm.
    struct Page {
        bridge: JsValue,
        view: JsValue,
    }

    impl Page {
        fn get(&self, name: &str) -> Result<JsValue, JsValue> {
            prop(&self.view, name)
        }

        fn set(&self, name: &str, value: &JsValue) -> Result<(), JsValue> {
            set(&self.view, name, value)
        }

        fn call(&self, name: &str, args: &[JsValue]) -> Result<JsValue, JsValue> {
            call(&self.bridge, name, args)
        }
    }

    struct EventInner {
        log: Element,
        input: HtmlTextAreaElement,
        page: Page,
        transcript: JsValue,
        composer: JsValue,
    }

    /// The page's `showEvent`: server events in, the transcript, composer and controls out.
    #[wasm_bindgen]
    pub struct PageEvents {
        inner: Rc<EventInner>,
        _listeners: Vec<Listener>,
    }

    #[wasm_bindgen]
    impl PageEvents {
        /// `bridge` is the page's `freehandPage`: its view object, command table and its callbacks.
        #[wasm_bindgen(constructor)]
        pub fn new(log: Element, bridge: JsValue) -> Result<PageEvents, JsValue> {
            let view = prop(&bridge, "view")?;
            let input = document()
                .get_element_by_id("input")
                .ok_or_else(|| JsValue::from_str("missing #input"))?
                .dyn_into::<HtmlTextAreaElement>()
                .map_err(|_| JsValue::from_str("#input is not a textarea"))?;
            let transcript: JsValue = Transcript::new(log.clone()).into();
            let composer: JsValue = Composer::new(transport(&bridge, &view, &log)?.into())?.into();
            let inner = Rc::new(EventInner {
                log,
                input,
                page: Page {
                    bridge,
                    view: view.clone(),
                },
                transcript,
                composer,
            });
            let mut listeners = Vec::new();
            {
                let weak = Rc::downgrade(&inner);
                Listener::add(
                    document().as_ref(),
                    "keydown",
                    true,
                    move |event: Event| {
                        if let Some(inner) = weak.upgrade()
                            && let Err(error) = inner.enter(&event)
                        {
                            throw_val(error);
                        }
                    },
                    &mut listeners,
                )?;
            }
            {
                let weak = Rc::downgrade(&inner);
                Listener::add(
                    document()
                        .get_element_by_id("composer")
                        .ok_or_else(|| JsValue::from_str("missing #composer"))?
                        .as_ref(),
                    "submit",
                    true,
                    move |event: Event| {
                        if let Some(inner) = weak.upgrade()
                            && let Err(error) = inner.submit(&event)
                        {
                            throw_val(error);
                        }
                    },
                    &mut listeners,
                )?;
            }
            {
                let weak = Rc::downgrade(&inner);
                let log = inner.log.clone();
                Listener::add(
                    log.as_ref(),
                    "click",
                    false,
                    move |event: Event| {
                        if let Some(inner) = weak.upgrade()
                            && let Err(error) = inner.click(&event)
                        {
                            throw_val(error);
                        }
                    },
                    &mut listeners,
                )?;
            }
            call(&inner.transcript, "set_session", &[prop(&view, "session")?])?;
            call(
                &inner.composer,
                "set_session",
                &[prop(&view, "session")?, prop(&view, "cwd")?],
            )?;
            Ok(PageEvents {
                inner,
                _listeners: listeners,
            })
        }

        /// The Rust transcript instance the page's other renderers still call.
        pub fn transcript(&self) -> JsValue {
            self.inner.transcript.clone()
        }

        /// The Rust composer instance the page's other renderers still call.
        pub fn composer(&self) -> JsValue {
            self.inner.composer.clone()
        }

        #[wasm_bindgen(js_name = hydrateHistory)]
        pub fn hydrate_history(&self, history: &JsValue) -> Result<(), JsValue> {
            self.inner.hydrate(history)
        }

        /// Applies one server event exactly as the page's `showEvent` did.
        pub fn show(&self, event: JsValue) -> Result<(), JsValue> {
            self.inner.show(event)
        }
    }

    impl EventInner {
        fn show(&self, event: JsValue) -> Result<(), JsValue> {
            let session = self.page.get("session")?;
            call(&self.transcript, "set_session", &[session])?;
            let kind = prop(&event, "type")?.as_string().unwrap_or_default();
            let queued = prop(&event, "queued")?.is_truthy();
            let mut event = event;
            let sent_pics = self.page.get("sentPics")?;
            if kind == "user"
                && sent_pics.is_truthy()
                && !queued
                && !prop(&event, "pics")?.is_truthy()
            {
                let restyled = copied(&event);
                set(restyled.as_ref(), "pics", &sent_pics)?;
                event = restyled.into();
                self.page.set("sentPics", &JsValue::NULL)?;
            }
            call(&self.composer, "apply_event", &[event.clone()])?;
            let stick = self.page.call("nearBottom", &[])?.is_truthy();
            if let Err(error) = call(
                &self.transcript,
                "apply",
                &[event.clone(), JsValue::from_f64(Date::now())],
            ) {
                web_sys::console::error_1(&error);
            }
            if stick {
                self.page.call("toBottom", &[])?;
            } else {
                self.page.call("syncLatest", &[])?;
            }
            self.switch(&kind, &event)
        }

        fn switch(&self, kind: &str, event: &JsValue) -> Result<(), JsValue> {
            match kind {
                "deleted" => {
                    if self.page.get("deleting")? == self.page.get("session")? {
                        return Ok(());
                    }
                    self.page.call(
                        "toast",
                        &[JsValue::from_str(
                            "this session was deleted (moved to Freehand's trash folder)",
                        )],
                    )?;
                    self.page.call("clearSession", &[])?;
                    quiet(self.page.call("loadOverview", &[])?);
                }
                "suggestion" => {
                    let suggestions =
                        prop(&window(), "freehandSuggestions").unwrap_or(JsValue::UNDEFINED);
                    if suggestions.is_truthy()
                        && let Ok(display) = prop(&suggestions, "display")
                            .and_then(|display| display.dyn_into::<Function>())
                    {
                        let _ = display.call1(&suggestions, event);
                    }
                }
                "hello" | "idle" => {
                    self.page.call("setState", &[prop(event, "state")?])?;
                    if kind == "idle" {
                        quiet(self.page.call("loadOverview", &[])?);
                        let _ = self.page.call("refreshChanged", &[])?;
                    }
                    let problem = prop(event, "problem")?;
                    if let Some(text) = problem.as_string().filter(|text| !text.is_empty()) {
                        self.page.call("notice", &[JsValue::from_str(&text)])?;
                    }
                }
                "user" => self.user(event, prop(event, "queued")?.is_truthy())?,
                "returned" | "unqueued" | "queue_changed" | "context_edit" | "compaction"
                | "flags" => {
                    let state = prop(event, "state")?;
                    if state.is_truthy() {
                        self.page.call("setState", &[state])?;
                    }
                }
                "title" => {
                    let title = document().get_element_by_id("title");
                    let editing = title.as_ref().is_some_and(active_is);
                    if !editing {
                        let state = copied(&self.page.get("state")?);
                        set(state.as_ref(), "title", &prop(event, "title")?)?;
                        self.page.call("setState", &[state.into()])?;
                    }
                    quiet(self.page.call("loadOverview", &[])?);
                }
                "shell_start" => {
                    let command = prop(event, "command")?.as_string().unwrap_or_default();
                    self.page.set("shelling", &JsValue::from_str(&command))?;
                    self.page
                        .call("notice", &[JsValue::from_str(&shell_notice(&command))])?;
                }
                "shell" => {
                    if self.page.get("shelling")?.is_truthy() {
                        self.page.set("shelling", &JsValue::NULL)?;
                        self.page.call("notice", &[JsValue::from_str("")])?;
                    }
                }
                "model_call" => {
                    if self.page.get("relist")?.is_truthy() {
                        self.page.set("relist", &JsValue::FALSE)?;
                        quiet(self.page.call("loadOverview", &[])?);
                    }
                }
                "tool_end" => {
                    self.page.call("refreshChangedSoon", &[])?;
                }
                "changes" => {
                    let _ = self.page.call("refreshChanged", &[])?;
                }
                "external" => self.external(event)?,
                "turn_end" => self.turn_end(event)?,
                _ => {}
            }
            Ok(())
        }

        fn user(&self, event: &JsValue, queued: bool) -> Result<(), JsValue> {
            if let Some(welcome) = self.log.query_selector(".welcome")? {
                welcome.remove();
            }
            let sent = self.page.get("sent")?;
            if Array::is_array(&sent) {
                sent.unchecked_ref::<Array>().push(&prop(event, "text")?);
            }
            if !queued {
                self.page.call("setChanges", &[JsValue::NULL])?;
            }
            let state = self.page.get("state")?;
            if !queued && state.is_truthy() && !prop(&state, "busy")?.is_truthy() {
                self.page
                    .set("turnStart", &JsValue::from_f64(Date::now()))?;
                let busy = copied(&state);
                set(busy.as_ref(), "busy", &JsValue::TRUE)?;
                set(busy.as_ref(), "stopping", &JsValue::FALSE)?;
                self.page.call("setState", &[busy.into()])?;
            }
            if state.is_truthy()
                && !prop(&state, "title")?.is_truthy()
                && let Some(title) = document().get_element_by_id("title")
                && title
                    .dyn_ref::<HtmlElement>()
                    .is_none_or(|title| !title.is_content_editable())
            {
                let text = prop(event, "text")?.as_string().unwrap_or_default();
                title.set_text_content(Some(&clip_title(&text)));
            }
            Ok(())
        }

        fn external(&self, event: &JsValue) -> Result<(), JsValue> {
            let top = self.log.scroll_top();
            let stick = self.page.call("nearBottom", &[])?.is_truthy();
            call(
                &self.transcript,
                "set_session",
                &[self.page.get("session")?],
            )?;
            let history = prop(event, "history")?;
            let state = prop(event, "state")?;
            call(
                &self.transcript,
                "replay",
                &[history.clone(), JsValue::from_bool(at_work(&state))],
            )?;
            self.hydrate(&history)?;
            self.page.call("setState", &[state])?;
            if !stick {
                self.page.set("stuck", &JsValue::FALSE)?;
                self.log.set_scroll_top(top);
                self.page.call("syncLatest", &[])?;
            }
            let _ = self.page.call("refreshChanged", &[])?;
            quiet(self.page.call("loadOverview", &[])?);
            if prop(event, "done")?.is_truthy() {
                self.page
                    .call("announce", &[JsValue::from_str("The model is done.")])?;
                self.page.call(
                    "ended",
                    &[
                        self.page.get("session")?,
                        self.state_title()?,
                        JsValue::from_str("The model is done."),
                    ],
                )?;
            }
            Ok(())
        }

        fn hydrate(&self, history: &JsValue) -> Result<(), JsValue> {
            let sent = Array::new();
            let user = JsValue::from_str("user");
            if let Some(history) = history.dyn_ref::<Array>() {
                for event in history.iter() {
                    if prop(&event, "type")? == user {
                        let text = prop(&event, "text")?;
                        if text.is_truthy() {
                            sent.push(&text);
                        }
                    }
                }
            }
            self.page.set("sent", sent.as_ref())?;
            self.page
                .set("userMessages", Set::new(&JsValue::UNDEFINED).as_ref())?;
            Ok(())
        }

        fn turn_end(&self, event: &JsValue) -> Result<(), JsValue> {
            let state = prop(event, "state")?;
            self.page.call("setState", &[state])?;
            let not_sent = prop(event, "not_sent")?;
            let give_back = prop(event, "give_back")?;
            if array_len(&not_sent) > 0 && array_len(&give_back) > 0 {
                let replaying = self.page.get("replaying")?.is_truthy();
                if !replaying {
                    let images = prop(event, "returned_images")?;
                    let images = if Array::is_array(&images) {
                        images
                    } else {
                        Array::new().into()
                    };
                    call(
                        &self.composer,
                        "restore",
                        &[JsValue::from_str(&strings(&give_back).join("\n\n")), images],
                    )?;
                }
            }
            let status = prop(event, "status")?.as_string().unwrap_or_default();
            let summary = prop(event, "summary")?.as_string().unwrap_or_default();
            let text = turn_text(&status, &summary);
            let good = matches!(status.as_str(), "replied" | "done");
            if !self.page.get("replaying")?.is_truthy() {
                self.page.call(
                    "announce",
                    &[JsValue::from_str(if good {
                        "The model is done."
                    } else {
                        &text
                    })],
                )?;
                self.page.call(
                    "ended",
                    &[
                        self.page.get("session")?,
                        self.state_title()?,
                        JsValue::from_str(if good { "The model is done." } else { &text }),
                    ],
                )?;
            }
            Ok(())
        }

        fn state_title(&self) -> Result<JsValue, JsValue> {
            let state = self.page.get("state")?;
            if state.is_truthy() {
                prop(&state, "title")
            } else {
                Ok(JsValue::UNDEFINED)
            }
        }

        /// The page's capture Enter handler: a shell or command line, never an IME confirmation.
        fn enter(&self, event: &Event) -> Result<(), JsValue> {
            let key = match event.clone().dyn_into::<KeyboardEvent>() {
                Ok(key) => key,
                Err(_) => return Ok(()),
            };
            if key.key() != "Enter"
                || key.shift_key()
                || key.is_composing()
                || key.key_code() == 229
            {
                return Ok(());
            }
            if !event.target().is_some_and(|target| {
                target.dyn_into::<Node>().is_ok_and(|target| {
                    target.is_same_node(Some(self.input.unchecked_ref::<Node>()))
                })
            }) {
                return Ok(());
            }
            self.special(event)?;
            Ok(())
        }

        fn submit(&self, event: &Event) -> Result<(), JsValue> {
            self.special(event)?;
            Ok(())
        }

        /// The page's `special`: asks the composer whether it took the line. The composer owns the
        /// command table, the shell rule and the input; the page callbacks still perform an effect.
        fn special(&self, event: &Event) -> Result<bool, JsValue> {
            let popup = call(&self.composer, "popup_items", &[])?
                .as_f64()
                .unwrap_or(0.0)
                > 0.0;
            let pending = call(&self.composer, "file_pending", &[])?
                .as_bool()
                .unwrap_or(false);
            if popup || pending {
                return Ok(false);
            }
            if call(&self.composer, "run_line", &[])?
                .as_bool()
                .unwrap_or(false)
            {
                event.prevent_default();
                event.stop_immediate_propagation();
                return Ok(true);
            }
            Ok(false)
        }

        fn click(&self, event: &Event) -> Result<(), JsValue> {
            let Some(target) = element_target(event) else {
                return Ok(());
            };
            if let Some(action) = target.closest("[data-act]")? {
                let text = action.get_attribute("data-text").unwrap_or_default();
                match action.get_attribute("data-act").as_deref() {
                    Some("copy") => {
                        self.page.call(
                            "copy",
                            &[
                                JsValue::from_str(&text),
                                JsValue::from_str("copied"),
                                value(&action),
                            ],
                        )?;
                    }
                    Some("rewind") => {
                        let n = action
                            .get_attribute("data-n")
                            .and_then(|n| n.parse::<f64>().ok())
                            .unwrap_or(f64::NAN);
                        self.page
                            .call("rewind", &[JsValue::from_f64(n), JsValue::from_str(&text)])?;
                    }
                    Some("changes") => {
                        let commit = action
                            .get_attribute("data-commit")
                            .filter(|commit| !commit.is_empty())
                            .map_or(JsValue::NULL, |commit| JsValue::from_str(&commit));
                        let to = action
                            .get_attribute("data-to")
                            .filter(|to| !to.is_empty())
                            .map_or(JsValue::NULL, |to| JsValue::from_str(&to));
                        self.page.call("showChanges", &[commit, to])?;
                    }
                    _ => {}
                }
                return Ok(());
            }
            if target.closest(".pics img")?.is_some() {
                self.page.call("viewPicture", &[value(event)])?;
            }
            Ok(())
        }
    }

    fn at_work(state: &JsValue) -> bool {
        if !state.is_truthy() {
            return false;
        }
        prop(state, "busy").is_ok_and(|busy| busy.is_truthy())
            || prop(state, "elsewhere").is_ok_and(|elsewhere| elsewhere.is_truthy())
    }

    async fn post(
        bridge: JsValue,
        view: JsValue,
        log: Element,
        path: String,
        body: JsValue,
    ) -> Result<JsValue, JsValue> {
        let message = path.ends_with("/message");
        if message {
            let images = prop(&body, "images").unwrap_or(JsValue::UNDEFINED);
            let pics = if array_len(&images) > 0 {
                let list = images.unchecked_ref::<Array>();
                let urls = Array::new();
                for index in 0..list.length() {
                    let image = list.get(index);
                    let name = prop(&image, "name")
                        .ok()
                        .and_then(|name| name.as_string())
                        .unwrap_or_default();
                    let data = prop(&image, "data")
                        .ok()
                        .and_then(|data| data.as_string())
                        .unwrap_or_default();
                    urls.push(&JsValue::from_str(&format!(
                        "data:image/{};base64,{data}",
                        pending_image_type(&name)
                    )));
                }
                urls.into()
            } else {
                JsValue::NULL
            };
            set(&view, "sentPics", &pics)?;
        }
        match app_request(path, body).await {
            Ok(result) => {
                if message {
                    let queued = prop(&result, "result")
                        .ok()
                        .and_then(|result| result.as_string())
                        .is_some_and(|result| result == "queued");
                    if queued {
                        set(&view, "sentPics", &JsValue::NULL)?;
                    } else {
                        if let Some(welcome) = log.query_selector(".welcome")? {
                            welcome.remove();
                        }
                        set(&view, "turnStart", &JsValue::from_f64(Date::now()))?;
                        set(&view, "relist", &JsValue::TRUE)?;
                        quiet(call(&bridge, "loadOverview", &[])?);
                    }
                }
                Ok(result)
            }
            Err(error) => {
                if message {
                    set(&view, "sentPics", &JsValue::NULL)?;
                }
                Err(error)
            }
        }
    }

    /// The composer's transport, built here so its request rules are not a second JavaScript body.
    fn transport(bridge: &JsValue, view: &JsValue, log: &Element) -> Result<Object, JsValue> {
        let object = Object::new();
        let post_bridge = bridge.clone();
        let post_view = view.clone();
        let post_log = log.clone();
        let post = Closure::<dyn FnMut(String, JsValue) -> JsValue>::new(
            move |path: String, body: JsValue| {
                future_to_promise(post(
                    post_bridge.clone(),
                    post_view.clone(),
                    post_log.clone(),
                    path,
                    body,
                ))
                .into()
            },
        );
        set(object.as_ref(), "post", &post.into_js_value())?;

        let ensure_bridge = bridge.clone();
        let ensure_view = view.clone();
        let ensure = Closure::<dyn FnMut() -> JsValue>::new(move || {
            let bridge = ensure_bridge.clone();
            let view = ensure_view.clone();
            future_to_promise(async move {
                let created = call(&bridge, "ensureSession", &[])?
                    .dyn_into::<Promise>()
                    .map_err(|_| JsValue::from_str("ensureSession did not return a Promise"))?;
                let done = JsFuture::from(created).await?;
                if done.is_truthy() {
                    prop(&view, "session")
                } else {
                    Ok(JsValue::NULL)
                }
            })
            .into()
        });
        set(object.as_ref(), "ensureSession", &ensure.into_js_value())?;

        let toast_bridge = bridge.clone();
        let toast = Closure::<dyn FnMut(String)>::new(move |text: String| {
            let _ = call(&toast_bridge, "toast", &[JsValue::from_str(&text)]);
        });
        set(object.as_ref(), "toast", &toast.into_js_value())?;

        let path_bridge = bridge.clone();
        let path_for = Closure::<dyn FnMut(JsValue) -> JsValue>::new(move |file: JsValue| {
            call(&path_bridge, "pathFor", &[file]).unwrap_or_else(|_| JsValue::from_str(""))
        });
        set(object.as_ref(), "pathFor", &path_for.into_js_value())?;

        let now = Closure::<dyn FnMut() -> f64>::new(Date::now);
        set(object.as_ref(), "now", &now.into_js_value())?;

        // The composer's command effects and suggestion state are the page's own callbacks; the module that
        // decides when to call them lives in Rust.
        for name in [
            "clearSession",
            "pickModelAndEffort",
            "pickEffort",
            "showChanges",
            "undo",
            "pickRewind",
            "showContext",
            "renameCurrent",
            "flagCurrent",
            "exportSession",
            "openSettings",
            "openDialog",
            "copy",
            "notice",
            "commands",
            "workdir",
            "desktop",
            "editingSuggestion",
            "acceptSuggestion",
            "cancelSuggestion",
        ] {
            let value = Reflect::get(bridge, &JsValue::from_str(name))?;
            if value.is_function() {
                set(object.as_ref(), name, &value)?;
            }
        }
        Ok(object)
    }

    struct Nodes {
        nav: Element,
        marks: Element,
        preview: Element,
    }

    #[derive(Clone)]
    struct TimelineInner {
        log: Element,
        rail: Rc<RefCell<TimelineRail>>,
        before_jump: Function,
        anchor: Rc<RefCell<Option<Element>>>,
        close_timer: Rc<Cell<Option<i32>>>,
        frame: Rc<Cell<bool>>,
    }

    impl TimelineInner {
        fn nodes(&self) -> Option<Nodes> {
            let nav = self
                .log
                .parent_element()?
                .query_selector(":scope > nav.timeline")
                .ok()
                .flatten()?;
            let marks = nav
                .query_selector(":scope > .timeline-marks")
                .ok()
                .flatten()?;
            let preview = document().get_element_by_id("timeline-preview")?;
            Some(Nodes {
                nav,
                marks,
                preview,
            })
        }

        fn engaged(&self) -> bool {
            let Some(nodes) = self.nodes() else {
                return false;
            };
            let hover = |node: &Element| node.matches(":hover").unwrap_or(false);
            hover(&nodes.nav)
                || hover(&nodes.preview)
                || nodes.nav.contains(
                    document()
                        .active_element()
                        .as_ref()
                        .map(|active| active.unchecked_ref::<Node>()),
                )
                || nodes.preview.contains(
                    document()
                        .active_element()
                        .as_ref()
                        .map(|active| active.unchecked_ref::<Node>()),
                )
        }

        fn redraw(&self) {
            if let Err(error) = self.rail.borrow_mut().render() {
                web_sys::console::error_1(&error);
                return;
            }
            let Some(nodes) = self.nodes() else {
                return;
            };
            if nodes
                .nav
                .dyn_ref::<HtmlElement>()
                .is_some_and(HtmlElement::hidden)
            {
                self.anchor.replace(None);
            }
            if let Some(anchor) = self.anchor.borrow().as_ref()
                && let Some(preview) = nodes.preview.dyn_ref::<HtmlElement>()
            {
                let _ = anchor.set_attribute(
                    "aria-expanded",
                    if preview.hidden() { "false" } else { "true" },
                );
            }
        }

        fn schedule(&self) {
            if self.frame.get() {
                return;
            }
            self.frame.set(true);
            let this = self.clone();
            let callback = Closure::once_into_js(move || {
                this.frame.set(false);
                this.redraw();
            });
            let _ = window().request_animation_frame(callback.unchecked_ref());
        }

        fn hide(&self) {
            if let Some(handle) = self.close_timer.take() {
                window().clear_timeout_with_handle(handle);
            }
            if let Some(anchor) = self.anchor.take() {
                let _ = anchor.set_attribute("aria-expanded", "false");
            }
            if let Err(error) = self.rail.borrow_mut().hide() {
                web_sys::console::error_1(&error);
            }
        }

        fn leave(&self) {
            if let Some(handle) = self.close_timer.take() {
                window().clear_timeout_with_handle(handle);
            }
            let this = self.clone();
            let callback = Closure::once_into_js(move || {
                if !this.engaged() {
                    this.hide();
                    this.schedule();
                }
            });
            if let Ok(handle) = window().set_timeout_with_callback_and_timeout_and_arguments_0(
                callback.unchecked_ref(),
                160,
            ) {
                self.close_timer.set(Some(handle));
            }
        }

        fn show(&self, button: Element, start: usize, end: usize) {
            if let Some(handle) = self.close_timer.take() {
                window().clear_timeout_with_handle(handle);
            }
            if let Err(error) = self.rail.borrow_mut().show(start, end) {
                web_sys::console::error_1(&error);
                return;
            }
            let found = self.nodes().and_then(|nodes| {
                nodes
                    .marks
                    .query_selector(&format!(
                        ".timeline-mark[data-start=\"{start}\"][data-end=\"{end}\"]"
                    ))
                    .ok()
                    .flatten()
            });
            let anchor = found.unwrap_or(button);
            let _ = anchor.set_attribute("aria-expanded", "true");
            self.anchor.replace(Some(anchor));
        }

        fn jump(&self, index: f64) {
            if !index.is_finite() || index < 0.0 || index.fract() != 0.0 {
                return;
            }
            let _ = self.before_jump.call0(&JsValue::UNDEFINED);
            self.hide();
            let smooth = window()
                .match_media("(prefers-reduced-motion: reduce)")
                .ok()
                .flatten()
                .is_none_or(|query| !query.matches());
            if let Err(error) = self.rail.borrow().seek(index as usize, smooth) {
                web_sys::console::error_1(&error);
            }
        }

        fn focus_anchor(&self) {
            if let Some(anchor) = self.anchor.borrow().as_ref()
                && let Some(html) = anchor.dyn_ref::<HtmlElement>()
            {
                let options = FocusOptions::new();
                options.set_prevent_scroll(true);
                let _ = html.focus_with_options(&options);
            }
        }
    }

    struct Observers {
        resize: ResizeObserver,
        _resize_callback: Closure<dyn FnMut(Array)>,
        mutation: MutationObserver,
        _mutation_callback: Closure<dyn FnMut(Array, MutationObserver)>,
    }

    impl Drop for Observers {
        fn drop(&mut self) {
            self.resize.disconnect();
            self.mutation.disconnect();
        }
    }

    /// The rail's pointer and keyboard glue: the Rust timeline decides the layout, marks and preview.
    #[wasm_bindgen]
    pub struct PageTimeline {
        _inner: TimelineInner,
        _listeners: Vec<Listener>,
        _observers: Option<Observers>,
    }

    #[wasm_bindgen]
    impl PageTimeline {
        #[wasm_bindgen(constructor)]
        pub fn new(log: Element, before_jump: Function) -> Result<PageTimeline, JsValue> {
            let inner = TimelineInner {
                rail: Rc::new(RefCell::new(TimelineRail::new(log.clone()))),
                log,
                before_jump,
                anchor: Rc::new(RefCell::new(None)),
                close_timer: Rc::new(Cell::new(None)),
                frame: Rc::new(Cell::new(false)),
            };
            let mut listeners = Vec::new();
            let rendered = inner.rail.borrow_mut().render();
            if let Err(error) = rendered {
                web_sys::console::error_1(&error);
                return Ok(PageTimeline {
                    _inner: inner,
                    _listeners: listeners,
                    _observers: None,
                });
            }
            let Some(nodes) = inner.nodes() else {
                return Ok(PageTimeline {
                    _inner: inner,
                    _listeners: listeners,
                    _observers: None,
                });
            };
            let (nav, marks, preview) = (nodes.nav, nodes.marks, nodes.preview);

            {
                let this = inner.clone();
                Listener::add(
                    marks.as_ref(),
                    "mouseover",
                    false,
                    move |event: Event| {
                        if let Some(button) = mark_at(&event) {
                            let known = this.anchor.borrow().as_ref().is_some_and(|anchor| {
                                anchor.is_same_node(Some(button.unchecked_ref::<Node>()))
                            });
                            if !known {
                                this.show(button.clone(), mark_start(&button), mark_end(&button));
                            }
                        }
                    },
                    &mut listeners,
                )?;
            }
            {
                let this = inner.clone();
                Listener::add(
                    marks.as_ref(),
                    "focusin",
                    false,
                    move |event: Event| {
                        if let Some(button) = mark_at(&event) {
                            this.show(button.clone(), mark_start(&button), mark_end(&button));
                        }
                    },
                    &mut listeners,
                )?;
            }
            {
                let this = inner.clone();
                Listener::add(
                    marks.as_ref(),
                    "click",
                    false,
                    move |event: Event| {
                        if let Some(button) = mark_at(&event) {
                            this.jump(mark_start(&button) as f64);
                        }
                    },
                    &mut listeners,
                )?;
            }
            {
                let this = inner.clone();
                Listener::add(
                    preview.as_ref(),
                    "click",
                    false,
                    move |event: Event| {
                        let Some(target) = element_target(&event) else {
                            return;
                        };
                        let Ok(Some(row)) = target.closest(".timeline-row") else {
                            return;
                        };
                        let index = row
                            .get_attribute("data-index")
                            .and_then(|index| index.parse::<f64>().ok())
                            .unwrap_or(f64::NAN);
                        this.jump(index);
                    },
                    &mut listeners,
                )?;
            }
            {
                let marks = marks.clone();
                let preview = preview.clone();
                Listener::add(
                    nav.as_ref(),
                    "keydown",
                    false,
                    move |event: Event| {
                        let Ok(key) = event.clone().dyn_into::<KeyboardEvent>() else {
                            return;
                        };
                        let Ok(buttons) = marks.query_selector_all(":scope > *") else {
                            return;
                        };
                        let length = buttons.length() as i32;
                        let active = document().active_element();
                        let index = (0..length)
                            .find(|index| {
                                buttons
                                    .get(*index as u32)
                                    .and_then(|node| node.dyn_into::<Element>().ok())
                                    .is_some_and(|candidate| {
                                        active.as_ref().is_some_and(|active| {
                                            active.is_same_node(Some(
                                                candidate.unchecked_ref::<Node>(),
                                            ))
                                        })
                                    })
                            })
                            .unwrap_or(-1);
                        let next = match key.key().as_str() {
                            "ArrowDown" => Some(std::cmp::min(length - 1, index + 1)),
                            "ArrowUp" => Some(std::cmp::max(0, index - 1)),
                            "Home" => Some(0),
                            "End" => Some(length - 1),
                            _ => None,
                        };
                        if let Some(next) = next {
                            event.prevent_default();
                            event.stop_propagation();
                            if next >= 0
                                && next < length
                                && let Some(node) = buttons.get(next as u32)
                                && let Ok(element) = node.dyn_into::<Element>()
                                && let Some(html) = element.dyn_ref::<HtmlElement>()
                            {
                                let _ = html.focus();
                            }
                        }
                        let hidden = preview
                            .dyn_ref::<HtmlElement>()
                            .is_none_or(HtmlElement::hidden);
                        if key.key() == "ArrowRight" && !hidden {
                            event.prevent_default();
                            if let Ok(Some(button)) = preview.query_selector("button")
                                && let Some(html) = button.dyn_ref::<HtmlElement>()
                            {
                                let _ = html.focus();
                            }
                        }
                    },
                    &mut listeners,
                )?;
            }
            for node in [&nav, &preview] {
                {
                    let this = inner.clone();
                    Listener::add(
                        node.as_ref(),
                        "mouseenter",
                        false,
                        move |_| {
                            if let Some(handle) = this.close_timer.take() {
                                window().clear_timeout_with_handle(handle);
                            }
                        },
                        &mut listeners,
                    )?;
                }
                {
                    let this = inner.clone();
                    Listener::add(
                        node.as_ref(),
                        "mouseleave",
                        false,
                        move |_| this.leave(),
                        &mut listeners,
                    )?;
                }
                {
                    let this = inner.clone();
                    Listener::add(
                        node.as_ref(),
                        "focusout",
                        false,
                        move |_| this.leave(),
                        &mut listeners,
                    )?;
                }
            }
            {
                let this = inner.clone();
                Listener::add(
                    document().as_ref(),
                    "keydown",
                    true,
                    move |event: Event| {
                        let Ok(key) = event.clone().dyn_into::<KeyboardEvent>() else {
                            return;
                        };
                        if key.key() != "Escape" || key.is_composing() || key.key_code() == 229 {
                            return;
                        }
                        let Some(nodes) = this.nodes() else {
                            return;
                        };
                        if nodes
                            .preview
                            .dyn_ref::<HtmlElement>()
                            .is_none_or(HtmlElement::hidden)
                        {
                            return;
                        }
                        event.prevent_default();
                        event.stop_immediate_propagation();
                        if document().active_element().is_some_and(|active| {
                            nodes.preview.contains(Some(active.unchecked_ref::<Node>()))
                        }) {
                            this.focus_anchor();
                        }
                        this.hide();
                    },
                    &mut listeners,
                )?;
            }
            {
                let this = inner.clone();
                let nav = nav.clone();
                let preview = preview.clone();
                Listener::add(
                    document().as_ref(),
                    "pointerdown",
                    false,
                    move |event: Event| {
                        let Some(target) = element_target(&event) else {
                            return;
                        };
                        if !contains(&nav, &target) && !contains(&preview, &target) {
                            this.hide();
                        }
                    },
                    &mut listeners,
                )?;
            }
            {
                let this = inner.clone();
                Listener::add(
                    marks.as_ref(),
                    "scroll",
                    false,
                    move |_| this.schedule(),
                    &mut listeners,
                )?;
            }
            {
                let this = inner.clone();
                Listener::add(
                    inner.log.as_ref(),
                    "scroll",
                    false,
                    move |_| this.schedule(),
                    &mut listeners,
                )?;
            }
            {
                let this = inner.clone();
                Listener::add(
                    window().as_ref(),
                    "resize",
                    false,
                    move |_| this.schedule(),
                    &mut listeners,
                )?;
            }
            {
                let this = inner.clone();
                Listener::add(
                    inner.log.as_ref(),
                    "load",
                    true,
                    move |_| this.schedule(),
                    &mut listeners,
                )?;
            }
            {
                let this = inner.clone();
                Listener::add(
                    inner.log.as_ref(),
                    "toggle",
                    true,
                    move |_| this.schedule(),
                    &mut listeners,
                )?;
            }

            let resize_callback = Closure::<dyn FnMut(Array)>::new({
                let this = inner.clone();
                move |_| this.schedule()
            });
            let resize = ResizeObserver::new(resize_callback.as_ref().unchecked_ref())?;
            resize.observe(&inner.log);
            let mutation_callback = Closure::<dyn FnMut(Array, MutationObserver)>::new({
                let this = inner.clone();
                let log = inner.log.clone();
                move |changes: Array, _observer: MutationObserver| {
                    let touched = (0..changes.length()).any(|index| {
                        changes
                            .get(index)
                            .dyn_into::<MutationRecord>()
                            .ok()
                            .and_then(|record| record.target())
                            .is_some_and(|target| {
                                target.is_same_node(Some(log.unchecked_ref::<Node>()))
                            })
                    });
                    if touched {
                        this.schedule();
                    }
                }
            });
            let mutation = MutationObserver::new(mutation_callback.as_ref().unchecked_ref())?;
            let init = MutationObserverInit::new();
            init.set_child_list(true);
            init.set_subtree(true);
            init.set_character_data(true);
            mutation.observe_with_options(&inner.log, &init)?;

            inner.schedule();
            Ok(PageTimeline {
                _inner: inner,
                _listeners: listeners,
                _observers: Some(Observers {
                    resize,
                    _resize_callback: resize_callback,
                    mutation,
                    _mutation_callback: mutation_callback,
                }),
            })
        }
    }

    fn mark_at(event: &Event) -> Option<Element> {
        element_target(event)?
            .closest(".timeline-mark")
            .ok()
            .flatten()
    }

    fn mark_start(mark: &Element) -> usize {
        mark.get_attribute("data-start")
            .and_then(|start| start.parse::<usize>().ok())
            .unwrap_or(0)
    }

    fn mark_end(mark: &Element) -> usize {
        mark.get_attribute("data-end")
            .and_then(|end| end.parse::<usize>().ok())
            .unwrap_or(0)
    }
}
