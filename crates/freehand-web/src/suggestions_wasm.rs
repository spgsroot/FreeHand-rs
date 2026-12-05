//! WebAssembly adapter for [`crate::suggestions`].
//!
//! The page's lexical state arrives through the small options object the initializer passes: current session,
//! conversation state, popup and pending-file flags, whether the composer has attachments, and the page's
//! `setInput`. Everything else — the hint markup, timers, `fetch` and the window listeners — lives here.

use std::cell::RefCell;
use std::rc::Rc;

use js_sys::{Function, Reflect};
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use web_sys::{Event, HtmlElement, HtmlTextAreaElement, Window, console};

use crate::app_shell_wasm::request_json;
use crate::suggestions::{Answer, DEBOUNCE_MS, Effect, Suggestions as Model, View};

const INPUT: &str = "input";
const HINT: &str = "next-question";
const WORDS: &str = "next-question-text";

/// The page's hint and one suggestion job.
#[wasm_bindgen]
pub struct Suggestions {
    inner: Rc<RefCell<Inner>>,
}

struct Inner {
    window: Window,
    input: HtmlTextAreaElement,
    hint: HtmlElement,
    words: HtmlElement,
    placeholder: String,
    options: Options,
    model: Model,
    timer: Option<i32>,
    timer_token: Option<u64>,
    closures: Vec<Closure<dyn FnMut(Event)>>,
}

struct Options {
    session: Function,
    state: Function,
    popup_items: Function,
    file_pending: Function,
    attachments: Function,
    set_input: Function,
}

#[wasm_bindgen]
impl Suggestions {
    #[wasm_bindgen(constructor)]
    pub fn new(options: JsValue) -> Result<Suggestions, JsValue> {
        let window = web_sys::window().ok_or_else(|| JsValue::from_str("no window"))?;
        let document = window
            .document()
            .ok_or_else(|| JsValue::from_str("no document"))?;
        let find = |id: &str| {
            document
                .get_element_by_id(id)
                .ok_or_else(|| JsValue::from_str(&format!("missing #{id}")))
        };
        let input = find(INPUT)?
            .dyn_into::<HtmlTextAreaElement>()
            .map_err(|_| JsValue::from_str("#input is not a textarea"))?;
        let hint = find(HINT)?
            .dyn_into::<HtmlElement>()
            .map_err(|_| JsValue::from_str("#next-question is not an element"))?;
        let words = find(WORDS)?
            .dyn_into::<HtmlElement>()
            .map_err(|_| JsValue::from_str("#next-question-text is not an element"))?;
        let placeholder = input.placeholder();
        let inner = Rc::new(RefCell::new(Inner {
            window,
            input,
            hint,
            words,
            placeholder,
            options: Options::parse(&options)?,
            model: Model::new(),
            timer: None,
            timer_token: None,
            closures: Vec::new(),
        }));
        Inner::listen(&inner)?;
        let suggestions = Suggestions { inner };
        suggestions.sync();
        Ok(suggestions)
    }

    /// A state change, from the page event or a caller that knows the conversation moved.
    pub fn sync(&self) {
        self.run(|model, view| model.sync(view));
    }

    pub fn cancel(&self) {
        self.run(|model, view| model.cancel(view));
    }

    /// Takes the hint into the input when it still belongs to the open empty draft.
    pub fn accept(&self) -> bool {
        let effects = {
            let mut inner = self.inner.borrow_mut();
            let view = inner.snapshot();
            inner.model.accept(&view)
        };
        let Some(effects) = effects else {
            return false;
        };
        self.apply(effects);
        self.reconcile();
        true
    }

    /// A pushed `suggestion` event. Results for another job, turn or page are ignored.
    pub fn display(&self, event: JsValue) {
        let Some(answer) = answer(&event) else {
            return;
        };
        self.run(|model, view| model.display(view, &answer));
    }

    #[wasm_bindgen(js_name = draftChanged)]
    pub fn draft_changed(&self) {
        self.run(|model, view| model.draft_changed(view));
    }

    pub fn editing(&self) {
        self.run(|model, view| model.editing(view));
    }

    /// Navigation hides the hint but is not dismissal; a finished result stays in the server's cache.
    pub fn leave(&self) {
        self.run(|model, view| model.leave(view));
    }

    pub fn resume(&self) {
        self.run(|model, view| model.resume(view));
    }
}

impl Suggestions {
    fn run(&self, decide: impl FnOnce(&mut Model, &View) -> Vec<Effect>) {
        let effects = {
            let mut inner = self.inner.borrow_mut();
            let view = inner.snapshot();
            decide(&mut inner.model, &view)
        };
        self.apply(effects);
        self.reconcile();
    }

    fn apply(&self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Hide => self.hide(),
                Effect::Show(text) => self.show(&text),
                Effect::SetInput(text) => self.set_input(&text),
                Effect::Request {
                    session,
                    turn,
                    token,
                } => self.request(session, turn, token),
                Effect::Cancel { session, turn } => self.send_cancel(session, turn),
            }
        }
    }

    fn hide(&self) {
        let inner = self.inner.borrow();
        inner.hint.set_hidden(true);
        inner.input.set_placeholder(&inner.placeholder);
        if let Err(error) = inner.input.remove_attribute("aria-describedby") {
            console::error_1(&error);
        }
    }

    fn show(&self, text: &str) {
        let inner = self.inner.borrow();
        inner.words.set_text_content(Some(text));
        if let Err(error) = inner.words.set_attribute("title", text) {
            console::error_1(&error);
        }
        inner.hint.set_hidden(false);
        inner.input.set_placeholder("");
        if let Err(error) = inner.input.set_attribute("aria-describedby", WORDS) {
            console::error_1(&error);
        }
    }

    fn set_input(&self, text: &str) {
        let callback = self.inner.borrow().options.set_input.clone();
        if let Err(error) = callback.call1(&JsValue::NULL, &JsValue::from_str(text)) {
            console::error_1(&error);
        }
    }

    fn request(&self, session: String, turn: String, token: u64) {
        let inner = Rc::clone(&self.inner);
        wasm_bindgen_futures::spawn_local(async move {
            let body = serde_json::json!({"turn": turn}).to_string();
            let path = format!("/api/sessions/{session}/suggestion");
            let Ok(value) = request_json(&path, Some(&JsValue::from_str(&body))).await else {
                return;
            };
            let answer = answer(&value).unwrap_or_default();
            let effects = {
                let mut state = inner.borrow_mut();
                let view = state.snapshot();
                state.model.deliver(token, &view, &answer)
            };
            let suggestions = Suggestions {
                inner: Rc::clone(&inner),
            };
            suggestions.apply(effects);
            suggestions.reconcile();
        });
    }

    fn send_cancel(&self, session: String, turn: String) {
        wasm_bindgen_futures::spawn_local(async move {
            let body = serde_json::json!({"turn": turn, "cancel": true}).to_string();
            let path = format!("/api/sessions/{session}/suggestion");
            let _ = request_json(&path, Some(&JsValue::from_str(&body))).await;
        });
    }

    fn reconcile(&self) {
        let mut inner = self.inner.borrow_mut();
        let desired = inner.model.armed();
        if inner.timer_token == desired {
            return;
        }
        if let Some(id) = inner.timer.take() {
            inner.window.clear_timeout_with_handle(id);
        }
        inner.timer_token = None;
        let Some(token) = desired else {
            return;
        };
        let weak = Rc::downgrade(&self.inner);
        let callback = Closure::once_into_js(move || {
            if let Some(inner) = weak.upgrade() {
                fire(inner, token);
            }
        });
        match inner
            .window
            .set_timeout_with_callback_and_timeout_and_arguments_0(
                callback.unchecked_ref(),
                DEBOUNCE_MS as i32,
            ) {
            Ok(id) => {
                inner.timer = Some(id);
                inner.timer_token = Some(token);
            }
            Err(error) => console::error_1(&error),
        }
    }
}

impl Inner {
    fn snapshot(&self) -> View {
        let session = call(&self.options.session)
            .and_then(|value| value.as_string())
            .filter(|session| !session.is_empty());
        let state = call(&self.options.state).unwrap_or(JsValue::UNDEFINED);
        let turn = field(&state, "suggestion_turn")
            .and_then(|value| value.as_string())
            .filter(|turn| !turn.is_empty());
        let enabled = field(&state, "next_question")
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        let at_work = field(&state, "busy")
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
            || field(&state, "elsewhere")
                .and_then(|value| value.as_bool())
                .unwrap_or(false);
        let popup_items = call(&self.options.popup_items)
            .and_then(|value| value.as_f64())
            .unwrap_or(0.0)
            .max(0.0) as usize;
        let file_pending = call(&self.options.file_pending)
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        let attachments = call(&self.options.attachments)
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        View {
            session,
            turn,
            enabled,
            at_work,
            popup_items,
            file_pending,
            empty: self.input.value().is_empty() && !attachments,
            attachments,
        }
    }

    fn listen(inner: &Rc<RefCell<Inner>>) -> Result<(), JsValue> {
        let (window, input) = {
            let state = inner.borrow();
            (state.window.clone(), state.input.clone())
        };
        let state = {
            let weak = Rc::downgrade(inner);
            Closure::<dyn FnMut(Event)>::new(move |_| {
                if let Some(inner) = weak.upgrade() {
                    Suggestions { inner }.sync();
                }
            })
        };
        window
            .add_event_listener_with_callback("freehand-state", state.as_ref().unchecked_ref())?;
        inner.borrow_mut().closures.push(state);
        let composing = {
            let weak = Rc::downgrade(inner);
            Closure::<dyn FnMut(Event)>::new(move |_| {
                if let Some(inner) = weak.upgrade() {
                    Suggestions { inner }.cancel();
                }
            })
        };
        input.add_event_listener_with_callback(
            "compositionstart",
            composing.as_ref().unchecked_ref(),
        )?;
        inner.borrow_mut().closures.push(composing);
        let leaving = {
            let weak = Rc::downgrade(inner);
            Closure::<dyn FnMut(Event)>::new(move |_| {
                if let Some(inner) = weak.upgrade() {
                    Suggestions { inner }.leave();
                }
            })
        };
        window.add_event_listener_with_callback("pagehide", leaving.as_ref().unchecked_ref())?;
        inner.borrow_mut().closures.push(leaving);
        let returning = {
            let weak = Rc::downgrade(inner);
            Closure::<dyn FnMut(Event)>::new(move |_| {
                if let Some(inner) = weak.upgrade() {
                    Suggestions { inner }.resume();
                }
            })
        };
        window.add_event_listener_with_callback("pageshow", returning.as_ref().unchecked_ref())?;
        inner.borrow_mut().closures.push(returning);
        Ok(())
    }
}

impl Options {
    fn parse(options: &JsValue) -> Result<Options, JsValue> {
        Ok(Options {
            session: function(options, "session")?,
            state: function(options, "state")?,
            popup_items: function(options, "popupItems")?,
            file_pending: function(options, "filePending")?,
            attachments: function(options, "attachments")?,
            set_input: function(options, "setInput")?,
        })
    }
}

fn function(options: &JsValue, name: &str) -> Result<Function, JsValue> {
    Reflect::get(options, &JsValue::from_str(name))?
        .dyn_into::<Function>()
        .map_err(|_| JsValue::from_str(&format!("suggestions: options.{name} is not a function")))
}

fn call(callback: &Function) -> Option<JsValue> {
    callback.call0(&JsValue::NULL).ok()
}

fn field(object: &JsValue, name: &str) -> Option<JsValue> {
    if object.is_null() || object.is_undefined() {
        return None;
    }
    Reflect::get(object, &JsValue::from_str(name)).ok()
}

fn answer(value: &JsValue) -> Option<Answer> {
    if value.is_null() || value.is_undefined() {
        return None;
    }
    Some(Answer {
        turn: field(value, "turn")
            .and_then(|value| value.as_string())
            .unwrap_or_default(),
        status: field(value, "status")
            .and_then(|value| value.as_string())
            .unwrap_or_default(),
        text: field(value, "text")
            .and_then(|value| value.as_string())
            .unwrap_or_default(),
    })
}

/// The debounce elapsed; the timer handle is spent before the model decides.
fn fire(inner: Rc<RefCell<Inner>>, token: u64) {
    {
        let mut state = inner.borrow_mut();
        state.timer = None;
        state.timer_token = None;
    }
    let effects = {
        let mut state = inner.borrow_mut();
        let view = state.snapshot();
        state.model.fire(token, &view)
    };
    let suggestions = Suggestions {
        inner: Rc::clone(&inner),
    };
    suggestions.apply(effects);
    suggestions.reconcile();
}
