//! The page's menus and dialogs, drawn and lived by the browser module.
//!
//! The page keeps only its callable names: `popMenu`, `openDialog`, `choose`, `askText` and `confirmDialog`
//! forward here, and the two lexical hooks (`view.menuFrom`, `dialogResolve`) are kept in step through
//! `app_dialogs_bind`. The choices themselves (geometry, type-ahead, stacking, outside presses) stay in
//! `app_ui`; this module reads the rects and owns the listeners, so a menu or a dialog has one owner from
//! open to close.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use js_sys::{Array, Date, Function, Object, Promise, Reflect};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{
    Document, Element, Event, EventTarget, FocusOptions, HtmlButtonElement, HtmlDialogElement,
    HtmlElement, HtmlInputElement, KeyboardEvent, Node, PointerEvent, Window,
};

use crate::app_ui;

thread_local! {
    static MENU: RefCell<Option<Menu>> = const { RefCell::new(None) };
    static BASE: RefCell<Option<Dialog>> = const { RefCell::new(None) };
    static STACKED: RefCell<Option<Dialog>> = const { RefCell::new(None) };
    static BASE_DONE: RefCell<Option<Function>> = const { RefCell::new(None) };
    static BINDINGS: RefCell<Bindings> = const {
        RefCell::new(Bindings { menu_from: None, dialog_resolve: None })
    };
    static NEXT_GENERATION: Cell<u64> = const { Cell::new(1) };
}

/// The page's lexical state, kept in step while its owners live in Rust.
#[derive(Default)]
struct Bindings {
    menu_from: Option<Function>,
    dialog_resolve: Option<Function>,
}

pub(crate) struct Listener {
    target: EventTarget,
    event: String,
    capture: bool,
    closure: Closure<dyn FnMut(Event)>,
}

impl Listener {
    pub(crate) fn new(
        target: &EventTarget,
        event: &str,
        capture: bool,
        closure: Closure<dyn FnMut(Event)>,
    ) -> Result<Self, JsValue> {
        let function: &Function = closure.as_ref().unchecked_ref();
        if capture {
            target.add_event_listener_with_callback_and_bool(event, function, true)?;
        } else {
            target.add_event_listener_with_callback(event, function)?;
        }
        Ok(Self {
            target: target.clone(),
            event: event.to_owned(),
            capture,
            closure,
        })
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let function: &Function = self.closure.as_ref().unchecked_ref();
        if self.capture {
            let _ = self.target.remove_event_listener_with_callback_and_bool(
                &self.event,
                function,
                true,
            );
        } else {
            let _ = self
                .target
                .remove_event_listener_with_callback(&self.event, function);
        }
    }
}

struct Menu {
    pop: Element,
    anchor: Element,
    listeners: Vec<Listener>,
}

impl Menu {
    fn detach(&mut self) {
        self.listeners.clear();
        self.pop.remove();
    }
}

struct Dialog {
    element: HtmlDialogElement,
    generation: u64,
    resolve: Function,
    // Owns the function the page calls to finish; dropping it is what invalidates that function.
    #[allow(dead_code)]
    done: Closure<dyn FnMut(JsValue)>,
    listeners: Vec<Listener>,
}

fn document() -> Result<Document, JsValue> {
    web_sys::window()
        .and_then(|window| window.document())
        .ok_or_else(|| JsValue::from_str("the page has no document"))
}

fn window() -> Result<Window, JsValue> {
    web_sys::window().ok_or_else(|| JsValue::from_str("the page has no window"))
}

fn dialog_element() -> Result<HtmlDialogElement, JsValue> {
    document()?
        .get_element_by_id("dialog")
        .ok_or_else(|| JsValue::from_str("the page has no dialog"))?
        .dyn_into::<HtmlDialogElement>()
        .map_err(|_| JsValue::from_str("#dialog is not a dialog"))
}

fn next_generation() -> u64 {
    NEXT_GENERATION.with(|next| {
        let generation = next.get();
        next.set(generation + 1);
        generation
    })
}

/// A callback that would drop its own closure while that closure runs cannot be dropped yet: hand the
/// value to a zero-delay timer, whose one-shot closure releases it once the JavaScript call has returned.
fn defer_drop<T: 'static>(value: T) {
    let slot = Rc::new(RefCell::new(Some(value)));
    let release = Closure::once_into_js(move || {
        let _ = slot.borrow_mut().take();
    });
    if let Ok(window) = window() {
        let _ = window
            .set_timeout_with_callback_and_timeout_and_arguments_0(release.unchecked_ref(), 0);
    }
}

fn set_menu_from(anchor: Option<&Element>) {
    BINDINGS.with(|bindings| {
        let bindings = bindings.borrow();
        let Some(setter) = bindings.menu_from.as_ref() else {
            return;
        };
        let value = match anchor {
            Some(anchor) => anchor.unchecked_ref::<JsValue>(),
            None => &JsValue::NULL,
        };
        let _ = setter.call1(&JsValue::NULL, value);
    });
}

fn set_dialog_resolve(resolve: Option<&Function>) {
    BINDINGS.with(|bindings| {
        let bindings = bindings.borrow();
        let Some(setter) = bindings.dialog_resolve.as_ref() else {
            return;
        };
        let value = match resolve {
            Some(resolve) => resolve.unchecked_ref::<JsValue>(),
            None => &JsValue::NULL,
        };
        let _ = setter.call1(&JsValue::NULL, value);
    });
}

fn same_menu(anchor: &Element) -> bool {
    MENU.with(|slot| {
        let menu = slot.borrow();
        let Some(menu) = menu.as_ref() else {
            return false;
        };
        if anchor.is_same_node(Some(menu.anchor.unchecked_ref::<Node>())) {
            return true;
        }
        match (
            anchor.get_attribute("data-menu"),
            menu.anchor.get_attribute("data-menu"),
        ) {
            (Some(anchor), Some(current)) => !anchor.is_empty() && anchor == current,
            _ => false,
        }
    })
}

fn take_menu() -> Option<Menu> {
    MENU.with(|slot| slot.borrow_mut().take())
}

fn close_menus() {
    if let Some(mut menu) = take_menu() {
        let _ = menu.anchor.set_attribute("aria-expanded", "false");
        menu.detach();
        defer_drop(menu);
    }
    if let Ok(document) = document() {
        if let Ok(nodes) = document.query_selector_all(".pop") {
            for index in 0..nodes.length() {
                if let Some(pop) = nodes
                    .item(index)
                    .and_then(|node| node.dyn_into::<Element>().ok())
                {
                    pop.remove();
                }
            }
        }
        if let Ok(open) = document.query_selector_all("[data-menu].open") {
            for index in 0..open.length() {
                if let Some(anchor) = open
                    .item(index)
                    .and_then(|node| node.dyn_into::<Element>().ok())
                {
                    let _ = anchor.class_list().remove_1("open");
                }
            }
        }
    }
    set_menu_from(None);
}

fn focus_input() {
    if let Ok(document) = document()
        && let Some(input) = document
            .get_element_by_id("input")
            .and_then(|element| element.dyn_into::<HtmlElement>().ok())
    {
        let _ = input.focus();
    }
}

fn replacement_trigger(anchor: &Element) -> Option<Element> {
    let name = anchor
        .get_attribute("data-menu")
        .filter(|name| !name.is_empty())?;
    let document = document().ok()?;
    let nodes = document.query_selector_all("[data-menu]").ok()?;
    for index in 0..nodes.length() {
        let node = nodes.item(index)?.dyn_into::<Element>().ok()?;
        if node.get_attribute("data-menu").as_deref() == Some(name.as_str()) {
            return Some(node);
        }
    }
    None
}

fn leave_menu() {
    let from = MENU.with(|slot| slot.borrow().as_ref().map(|menu| menu.anchor.clone()));
    close_menus();
    let again = match from {
        Some(anchor) if anchor.is_connected() => Some(anchor),
        Some(anchor) => replacement_trigger(&anchor),
        None => None,
    };
    let Some(again) = again else {
        focus_input();
        return;
    };
    if !again.is_connected() {
        focus_input();
        return;
    }
    let _ = again.class_list().add_1("open");
    let focused = again
        .dyn_ref::<HtmlElement>()
        .filter(|element| element.offset_parent().is_some())
        .map(|element| element.focus().is_ok())
        .unwrap_or(false);
    if !focused {
        focus_input();
    }
    let _ = again.class_list().remove_1("open");
}

fn menu_labels(pop: &Element) -> Result<Vec<String>, JsValue> {
    let buttons = pop.query_selector_all("button:not(:disabled)")?;
    let mut labels = Vec::with_capacity(buttons.length() as usize);
    for index in 0..buttons.length() {
        let Some(button) = buttons
            .item(index)
            .and_then(|node| node.dyn_into::<Element>().ok())
        else {
            labels.push(String::new());
            continue;
        };
        let label = button
            .query_selector(".menu-label")?
            .unwrap_or_else(|| button.clone());
        labels.push(label.text_content().unwrap_or_default().trim().to_owned());
    }
    Ok(labels)
}

fn menu_items(pop: &Element) -> Result<Vec<Element>, JsValue> {
    let buttons = pop.query_selector_all("button:not(:disabled)")?;
    let mut items = Vec::with_capacity(buttons.length() as usize);
    for index in 0..buttons.length() {
        if let Some(button) = buttons
            .item(index)
            .and_then(|node| node.dyn_into::<Element>().ok())
        {
            items.push(button);
        }
    }
    Ok(items)
}

fn install_menu_keys(pop: &Element) -> Result<Listener, JsValue> {
    let keyed = pop.clone();
    let mut prefix = String::new();
    let mut typed_at = 0.0;
    let keys = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
        let Ok(key) = event.clone().dyn_into::<KeyboardEvent>() else {
            return;
        };
        // An IME's own key and the keys with a modifier are not the menu's.
        if key.is_composing()
            || key.key_code() == 229
            || key.ctrl_key()
            || key.meta_key()
            || key.alt_key()
        {
            return;
        }
        if key.key() == "Tab" {
            // Let the browser move from the trigger to its next control after the menu is dismissed.
            leave_menu();
            return;
        }
        let Ok(labels) = menu_labels(&keyed) else {
            return;
        };
        let Ok(items) = menu_items(&keyed) else {
            return;
        };
        let active = document()
            .ok()
            .and_then(|document| document.active_element());
        let at = active
            .filter(|active| {
                items
                    .iter()
                    .any(|item| item.is_same_node(Some(active.unchecked_ref::<Node>())))
            })
            .and_then(|active| {
                items
                    .iter()
                    .position(|item| item.is_same_node(Some(active.unchecked_ref::<Node>())))
            })
            .map(|index| index as i32)
            .unwrap_or(-1);
        let target = app_ui::menu_key(&key.key(), at, &labels, &prefix, Date::now() - typed_at);
        if target.kind == "typed" {
            prefix = target.prefix;
            typed_at = Date::now();
        }
        if target.kind != "none" {
            event.prevent_default();
        }
        if target.index >= 0
            && let Some(item) = items.get(target.index as usize)
        {
            let _ = item.dyn_ref::<HtmlElement>().map(HtmlElement::focus);
        }
    });
    Listener::new(pop.unchecked_ref::<EventTarget>(), "keydown", false, keys)
}

fn install_watch(menu: &mut Menu) -> Result<(), JsValue> {
    let page = document()?;
    let window = window()?;
    let pop = menu.pop.clone();
    let anchor = menu.anchor.clone();

    let away = {
        let pop = pop.clone();
        let anchor = anchor.clone();
        Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            let Some(target) = event.target() else {
                close_menus();
                return;
            };
            if target
                .dyn_ref::<Node>()
                .map(|node| pop.contains(Some(node)))
                .unwrap_or(false)
            {
                return;
            }
            if target
                .dyn_ref::<Node>()
                .map(|node| anchor.contains(Some(node)))
                .unwrap_or(false)
            {
                return;
            }
            let trigger = target
                .dyn_ref::<Element>()
                .and_then(|element| element.closest("[data-menu]").ok().flatten());
            if trigger.as_ref().map(same_menu).unwrap_or(false) {
                return;
            }
            close_menus();
        })
    };
    menu.listeners.push(Listener::new(
        page.unchecked_ref::<EventTarget>(),
        "pointerdown",
        true,
        away,
    )?);

    let focused = {
        let pop = pop.clone();
        let anchor = anchor.clone();
        Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            let Some(target) = event.target() else {
                return;
            };
            if target
                .dyn_ref::<Node>()
                .map(|node| pop.contains(Some(node)))
                .unwrap_or(false)
            {
                return;
            }
            if target
                .dyn_ref::<Node>()
                .map(|node| anchor.contains(Some(node)))
                .unwrap_or(false)
            {
                return;
            }
            let trigger = target
                .dyn_ref::<Element>()
                .and_then(|element| element.closest("[data-menu]").ok().flatten());
            if trigger.as_ref().map(same_menu).unwrap_or(false) {
                return;
            }
            close_menus();
        })
    };
    menu.listeners.push(Listener::new(
        page.unchecked_ref::<EventTarget>(),
        "focusin",
        false,
        focused,
    )?);

    let resized = {
        let pop = pop.clone();
        Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            let inside = document()
                .ok()
                .and_then(|document| document.active_element())
                .map(|active| pop.contains(Some(active.unchecked_ref::<Node>())))
                .unwrap_or(false);
            if inside {
                leave_menu();
            } else {
                close_menus();
            }
        })
    };
    menu.listeners.push(Listener::new(
        window.unchecked_ref::<EventTarget>(),
        "resize",
        false,
        resized,
    )?);
    Ok(())
}

fn append_label(document: &Document, button: &Element, label: &JsValue) -> Result<(), JsValue> {
    if let Some(text) = label.as_string() {
        button.append_child(&document.create_text_node(&text))?;
    } else if let Some(node) = label.dyn_ref::<Node>() {
        button.append_child(node)?;
    }
    Ok(())
}

fn build_menu_rows(
    document: &Document,
    pop: &HtmlElement,
    rows: JsValue,
    listeners: &mut Vec<Listener>,
) -> Result<(), JsValue> {
    let rows = rows
        .dyn_into::<Array>()
        .map_err(|_| JsValue::from_str("a menu's rows are an array"))?;
    for index in 0..rows.length() {
        let row = rows.get(index);
        if let Some(text) = row.as_string() {
            if text == "-" {
                let rule = document.create_element("hr")?;
                pop.append_child(&rule)?;
            } else {
                let head = document.create_element("div")?;
                head.set_class_name("sub");
                head.set_text_content(Some(&text));
                pop.append_child(&head)?;
            }
            continue;
        }
        let values = row
            .dyn_into::<Array>()
            .map_err(|_| JsValue::from_str("a menu row is a string or an array"))?;
        let label = values.get(0);
        let action = values.get(1);
        let class = values.get(2).as_string().unwrap_or_default();
        let button = document
            .create_element("button")?
            .dyn_into::<HtmlButtonElement>()
            .map_err(|_| JsValue::from_str("a menu row is not a button"))?;
        button.set_class_name(&class);
        button.set_type("button");
        append_label(document, button.as_ref(), &label)?;
        if let Ok(action) = action.dyn_into::<Function>() {
            let click = Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
                close_menus();
                let _ = action.call0(&JsValue::NULL);
            });
            listeners.push(Listener::new(button.as_ref(), "click", false, click)?);
        }
        button.set_attribute("role", "menuitem")?;
        pop.append_child(button.as_ref())?;
    }
    Ok(())
}

fn place_menu(anchor: &Element, pop: &HtmlElement) -> Result<(), JsValue> {
    let anchor_box = anchor.get_bounding_client_rect();
    let window = window()?;
    let viewport_width = window
        .inner_width()?
        .as_f64()
        .ok_or_else(|| JsValue::from_str("the page has no width"))?;
    let viewport_height = window
        .inner_height()?
        .as_f64()
        .ok_or_else(|| JsValue::from_str("the page has no height"))?;
    let layout = app_ui::menu_layout(
        anchor_box.left(),
        anchor_box.top(),
        anchor_box.width(),
        anchor_box.height(),
        f64::from(pop.offset_width()),
        f64::from(pop.offset_height()),
        viewport_width,
        viewport_height,
    );
    let style = pop.style();
    style.set_property("left", &format!("{}px", layout.left))?;
    style.set_property("top", &format!("{}px", layout.top))?;
    style.set_property(
        "transform-origin",
        &format!(
            "{}px {}",
            layout.origin_x.round() as i64,
            if layout.below { "top" } else { "bottom" }
        ),
    )?;
    Ok(())
}

fn focus_menu_later(pop: &HtmlElement) {
    let pop = pop.clone();
    let options = FocusOptions::new();
    options.set_prevent_scroll(true);
    let focus = Closure::once_into_js(move || {
        if pop.is_connected() {
            let _ = pop.focus_with_options(&options);
        }
    });
    if let Ok(window) = window() {
        let _ =
            window.set_timeout_with_callback_and_timeout_and_arguments_0(focus.unchecked_ref(), 0);
    }
}

#[wasm_bindgen]
pub fn app_dialogs_bind(menu_from: &Function, dialog_resolve: &Function) {
    BINDINGS.with(|bindings| {
        let mut bindings = bindings.borrow_mut();
        bindings.menu_from = Some(menu_from.clone());
        bindings.dialog_resolve = Some(dialog_resolve.clone());
    });
}

#[wasm_bindgen]
pub fn app_close_menus() {
    close_menus();
}

#[wasm_bindgen]
pub fn app_leave_menu() {
    leave_menu();
}

#[wasm_bindgen]
pub fn app_toggle_menu_closed(anchor: &Element) -> bool {
    let open = document()
        .ok()
        .and_then(|document| document.query_selector(".pop").ok().flatten())
        .is_some();
    if !open || !same_menu(anchor) {
        return false;
    }
    leave_menu();
    true
}

#[wasm_bindgen]
pub fn app_watch_menu(pop: &Element, anchor: &Element) -> Result<(), JsValue> {
    if let Some(mut previous) = take_menu() {
        previous.detach();
        drop(previous);
    }
    let mut menu = Menu {
        pop: pop.clone(),
        anchor: anchor.clone(),
        listeners: Vec::new(),
    };
    install_watch(&mut menu)?;
    MENU.with(|slot| *slot.borrow_mut() = Some(menu));
    set_menu_from(Some(anchor));
    Ok(())
}

#[wasm_bindgen]
pub fn app_pop_menu(anchor: &Element, rows: JsValue, cls: &str) -> Result<JsValue, JsValue> {
    if app_toggle_menu_closed(anchor) {
        return Ok(JsValue::UNDEFINED);
    }
    close_menus();
    let document = document()?;
    anchor.set_attribute("aria-expanded", "true")?;
    if anchor
        .get_attribute("data-menu")
        .filter(|name| !name.is_empty())
        .is_some()
    {
        anchor.class_list().add_1("open")?;
    }
    let pop = document
        .create_element("div")?
        .dyn_into::<HtmlElement>()
        .map_err(|_| JsValue::from_str("a menu is not an element"))?;
    build_pop(document, anchor, rows, cls, pop)
}

fn build_pop(
    document: Document,
    anchor: &Element,
    rows: JsValue,
    cls: &str,
    pop: HtmlElement,
) -> Result<JsValue, JsValue> {
    let class = if cls.is_empty() {
        "pop".to_owned()
    } else {
        format!("pop {cls}")
    };
    pop.set_class_name(&class);
    let outcome = (|| -> Result<Vec<Listener>, JsValue> {
        let mut listeners = Vec::new();
        build_menu_rows(&document, &pop, rows, &mut listeners)?;
        listeners.push(install_menu_keys(pop.as_ref())?);
        pop.set_tab_index(-1);
        pop.set_attribute("role", "menu")?;
        document
            .body()
            .ok_or_else(|| JsValue::from_str("the page has no body"))?
            .append_child(pop.as_ref())?;
        focus_menu_later(&pop);
        place_menu(anchor, &pop)?;
        Ok(listeners)
    })();
    let listeners = match outcome {
        Ok(listeners) => listeners,
        Err(error) => {
            pop.remove();
            return Err(error);
        }
    };
    let mut menu = Menu {
        pop: pop.clone().into(),
        anchor: anchor.clone(),
        listeners,
    };
    if let Err(error) = install_watch(&mut menu) {
        pop.remove();
        return Err(error);
    }
    MENU.with(|slot| *slot.borrow_mut() = Some(menu));
    set_menu_from(Some(anchor));
    Ok(pop.into())
}

// ---- dialogs ------------------------------------------------------------------------------------------------------

fn dialog_alive(generation: u64, stacked: bool) -> bool {
    if stacked {
        STACKED.with(|slot| {
            slot.borrow()
                .as_ref()
                .map(|dialog| dialog.generation == generation)
                .unwrap_or(false)
        })
    } else {
        BASE.with(|slot| {
            slot.borrow()
                .as_ref()
                .map(|dialog| dialog.generation == generation)
                .unwrap_or(false)
        })
    }
}

fn dialog_add(generation: u64, stacked: bool, listener: Listener) {
    if stacked {
        STACKED.with(|slot| {
            let mut slot = slot.borrow_mut();
            if let Some(dialog) = slot.as_mut()
                && dialog.generation == generation
            {
                dialog.listeners.push(listener);
            }
        });
    } else {
        BASE.with(|slot| {
            let mut slot = slot.borrow_mut();
            if let Some(dialog) = slot.as_mut()
                && dialog.generation == generation
            {
                dialog.listeners.push(listener);
            }
        });
    }
}

fn dialog_extend(generation: u64, stacked: bool, listeners: Vec<Listener>) {
    if stacked {
        STACKED.with(|slot| {
            let mut slot = slot.borrow_mut();
            if let Some(dialog) = slot.as_mut()
                && dialog.generation == generation
            {
                dialog.listeners.extend(listeners);
            }
        });
    } else {
        BASE.with(|slot| {
            let mut slot = slot.borrow_mut();
            if let Some(dialog) = slot.as_mut()
                && dialog.generation == generation
            {
                dialog.listeners.extend(listeners);
            }
        });
    }
}

fn abort_dialog(generation: u64, stacked: bool) -> bool {
    let dialog = if stacked {
        STACKED.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot
                .as_ref()
                .map(|dialog| dialog.generation == generation)
                .unwrap_or(false)
            {
                slot.take()
            } else {
                None
            }
        })
    } else {
        BASE.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot
                .as_ref()
                .map(|dialog| dialog.generation == generation)
                .unwrap_or(false)
            {
                slot.take()
            } else {
                None
            }
        })
    };
    let Some(mut dialog) = dialog else {
        return false;
    };
    dialog.listeners.clear();
    if dialog.element.open() {
        dialog.element.close();
    }
    if stacked {
        dialog.element.remove();
    } else {
        BASE_DONE.with(|slot| *slot.borrow_mut() = None);
        set_dialog_resolve(None);
    }
    defer_drop(dialog);
    true
}

fn close_stacked_dialogs() {
    let Ok(document) = document() else {
        return;
    };
    let Ok(nodes) = document.query_selector_all("dialog.stacked[open]") else {
        return;
    };
    for index in 0..nodes.length() {
        if let Some(dialog) = nodes
            .item(index)
            .and_then(|node| node.dyn_into::<HtmlDialogElement>().ok())
        {
            dialog.close();
        }
    }
}

fn focus_input_when_idle(element: HtmlDialogElement) {
    let Ok(document) = document() else {
        return;
    };
    let focus = Closure::once_into_js(move || {
        if element.open() {
            return;
        }
        let active = document.active_element();
        let body = document.body();
        let idle = match (active.as_ref(), body.as_ref()) {
            (None, _) => true,
            (Some(active), Some(body)) => active.is_same_node(Some(body.unchecked_ref::<Node>())),
            (Some(_), None) => false,
        };
        if idle
            && let Some(input) = document
                .get_element_by_id("input")
                .and_then(|element| element.dyn_into::<HtmlElement>().ok())
        {
            let _ = input.focus();
        }
    });
    if let Ok(window) = window() {
        let _ =
            window.set_timeout_with_callback_and_timeout_and_arguments_0(focus.unchecked_ref(), 0);
    }
}

fn settle_base(generation: u64, value: JsValue) {
    let dialog = BASE.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot
            .as_ref()
            .map(|dialog| dialog.generation == generation)
            .unwrap_or(false)
        {
            slot.take()
        } else {
            None
        }
    });
    let Some(mut dialog) = dialog else {
        return;
    };
    dialog.listeners.clear();
    BASE_DONE.with(|slot| *slot.borrow_mut() = None);
    set_dialog_resolve(None);
    close_stacked_dialogs();
    if dialog.element.open() {
        dialog.element.close();
    }
    let _ = dialog.resolve.call1(&JsValue::NULL, &value);
    focus_input_when_idle(dialog.element.clone());
    defer_drop(dialog);
}

fn settle_stacked(generation: u64, value: JsValue) {
    let dialog = STACKED.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot
            .as_ref()
            .map(|dialog| dialog.generation == generation)
            .unwrap_or(false)
        {
            slot.take()
        } else {
            None
        }
    });
    let Some(mut dialog) = dialog else {
        return;
    };
    dialog.listeners.clear();
    if dialog.element.open() {
        dialog.element.close();
    }
    dialog.element.remove();
    let _ = dialog.resolve.call1(&JsValue::NULL, &value);
    defer_drop(dialog);
}

fn settle_base_current() {
    let generation = BASE.with(|slot| slot.borrow().as_ref().map(|dialog| dialog.generation));
    if let Some(generation) = generation {
        settle_base(generation, JsValue::NULL);
        return;
    }
    if let Ok(element) = dialog_element()
        && element.open()
    {
        element.close();
    }
}

fn settle_stacked_current() {
    let generation = STACKED.with(|slot| slot.borrow().as_ref().map(|dialog| dialog.generation));
    if let Some(generation) = generation {
        settle_stacked(generation, JsValue::NULL);
    }
}

fn attach_cancel(
    element: &HtmlDialogElement,
    generation: u64,
    stacked: bool,
) -> Result<Listener, JsValue> {
    let box_ = element.clone();
    let cancel = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
        event.prevent_default();
        let document = match document() {
            Ok(document) => document,
            Err(_) => return,
        };
        if let Some(field) = document.active_element()
            && box_.contains(Some(field.unchecked_ref::<Node>()))
            && let Ok(input) = field.dyn_into::<HtmlInputElement>()
            && !input.value().is_empty()
            && [
                "text", "password", "search", "email", "url", "tel", "number",
            ]
            .contains(&input.type_().as_str())
        {
            // Esc leaves the field, a second Esc the dialog.
            let _ = input.blur();
            return;
        }
        if stacked {
            settle_stacked(generation, JsValue::NULL);
        } else {
            settle_base(generation, JsValue::NULL);
        }
    });
    Listener::new(element.as_ref(), "cancel", false, cancel)
}

fn pointer_outside(element: &HtmlDialogElement, event: &Event) -> bool {
    if !element.open() {
        return false;
    }
    let Ok(document) = document() else {
        return false;
    };
    let Ok(open) = document.query_selector_all("dialog[open]") else {
        return false;
    };
    if open.length() == 0 {
        return false;
    }
    let Some(top) = open.item(open.length() - 1) else {
        return false;
    };
    if !top.is_same_node(Some(element.unchecked_ref::<Node>())) {
        return false;
    }
    let Ok(pointer) = event.clone().dyn_into::<PointerEvent>() else {
        return false;
    };
    let rect = element.get_bounding_client_rect();
    let target = event.target();
    let target_node = target.as_ref().and_then(|target| target.dyn_ref::<Node>());
    let target_is_box = target_node
        .map(|target| target.is_same_node(Some(element.unchecked_ref::<Node>())))
        .unwrap_or(false);
    let target_in_control = target
        .as_ref()
        .and_then(|target| target.dyn_ref::<Element>())
        .and_then(|target| {
            target
                .closest("img,button,a,input,select,textarea,.picture-controls")
                .ok()
                .flatten()
        })
        .is_some();
    app_ui::dialog_outside(
        element.class_list().contains("picture"),
        target_is_box,
        target_in_control,
        f64::from(pointer.client_x()),
        f64::from(pointer.client_y()),
        rect.left(),
        rect.top(),
        rect.right(),
        rect.bottom(),
    )
}

fn attach_outside(
    element: &HtmlDialogElement,
    generation: u64,
    stacked: bool,
) -> Result<Vec<Listener>, JsValue> {
    let down = Rc::new(Cell::new(None::<(i32, f64, f64)>));
    let start = {
        let element = element.clone();
        let down = Rc::clone(&down);
        Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            let Ok(pointer) = event.clone().dyn_into::<PointerEvent>() else {
                return;
            };
            if pointer.button() == 0 && pointer_outside(&element, &event) {
                down.set(Some((
                    pointer.pointer_id(),
                    f64::from(pointer.client_x()),
                    f64::from(pointer.client_y()),
                )));
            } else {
                down.set(None);
            }
        })
    };
    let finish = {
        let element = element.clone();
        let down = Rc::clone(&down);
        Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            let Ok(pointer) = event.clone().dyn_into::<PointerEvent>() else {
                return;
            };
            let Some((id, x, y)) = down.get() else {
                return;
            };
            down.set(None);
            if !pointer_outside(&element, &event) {
                return;
            }
            if app_ui::dialog_drag_dismiss(
                id,
                pointer.pointer_id(),
                x,
                y,
                f64::from(pointer.client_x()),
                f64::from(pointer.client_y()),
                true,
            ) {
                event.prevent_default();
                event.stop_propagation();
                if stacked {
                    settle_stacked(generation, JsValue::NULL);
                } else {
                    settle_base(generation, JsValue::NULL);
                }
            }
        })
    };
    let cancelled = {
        let down = Rc::clone(&down);
        Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            down.set(None);
        })
    };
    Ok(vec![
        Listener::new(element.as_ref(), "pointerdown", false, start)?,
        Listener::new(element.as_ref(), "pointerup", false, finish)?,
        Listener::new(element.as_ref(), "pointercancel", false, cancelled)?,
    ])
}

pub(crate) type Builder<'a> =
    dyn FnMut(&HtmlDialogElement, &Function, &mut Vec<Listener>) -> Result<(), JsValue> + 'a;

fn open_dialog(build: &mut Builder, cls: &str) -> Result<Promise, JsValue> {
    if document()?.query_selector(".pop")?.is_some() {
        leave_menu();
    }
    let element = dialog_element()?;
    let mode = app_ui::dialog_mode(
        element.open(),
        element.class_list().contains("settings"),
        cls.contains("settings"),
    );
    if mode == "stacked" {
        return stacked_dialog(build, cls);
    }
    if mode == "replace" {
        settle_base_current();
    }
    start_base_promise(build, cls, element)
}

/// The same base-dialog open/build/finish path for a Rust owner. The builder draws into the page's one
/// dialog and may add listeners whose lifetime is exactly this dialog's; finish through the given function.
pub(crate) fn open_rust_dialog(build: &mut Builder<'_>, class: &str) -> Result<Promise, JsValue> {
    open_dialog(build, class)
}

/// Whether `done` is still the finish function of the base dialog on screen.
pub(crate) fn base_done_is_current(done: &Function) -> bool {
    BASE_DONE.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|current| Object::is(current, done))
    })
}

fn start_base_promise(
    build: &mut Builder,
    cls: &str,
    element: HtmlDialogElement,
) -> Result<Promise, JsValue> {
    Ok(Promise::new(&mut |resolve, reject| {
        if let Err(error) = start_base(build, cls, &element, resolve) {
            let _ = reject.call1(&JsValue::NULL, &error);
        }
    }))
}

fn start_base(
    build: &mut Builder,
    cls: &str,
    element: &HtmlDialogElement,
    resolve: Function,
) -> Result<(), JsValue> {
    let generation = next_generation();
    let box_ = element.clone();
    let done = Closure::<dyn FnMut(JsValue)>::new(move |value: JsValue| {
        settle_base(generation, value);
    });
    let done_function: Function = done.as_ref().unchecked_ref::<Function>().clone();
    element.set_class_name(cls);
    Reflect::set(
        element.unchecked_ref::<JsValue>(),
        &JsValue::from_str("onkeydown"),
        &JsValue::NULL,
    )?;
    let _ = element.remove_attribute("aria-label");
    let _ = element.remove_attribute("aria-labelledby");
    element.replace_children_with_node_0();
    BASE.with(|slot| {
        *slot.borrow_mut() = Some(Dialog {
            element: element.clone(),
            generation,
            resolve,
            done,
            listeners: Vec::new(),
        });
    });
    set_dialog_resolve(Some(&done_function));
    BASE_DONE.with(|slot| *slot.borrow_mut() = Some(done_function.clone()));

    let outcome = (|| -> Result<(), JsValue> {
        let close = {
            let box_ = box_.clone();
            Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
                if !box_.open() {
                    settle_base(generation, JsValue::NULL);
                }
            })
        };
        dialog_add(
            generation,
            false,
            Listener::new(element.as_ref(), "close", false, close)?,
        );
        let mut built = Vec::new();
        build(element, &done_function, &mut built)?;
        dialog_extend(generation, false, built);
        if !dialog_alive(generation, false) {
            return Ok(());
        }
        let cancel = attach_cancel(element, generation, false)?;
        dialog_add(generation, false, cancel);
        for listener in attach_outside(element, generation, false)? {
            dialog_add(generation, false, listener);
        }
        if !dialog_alive(generation, false) {
            return Ok(());
        }
        element.show_modal()?;
        let _ = element.focus();
        Ok(())
    })();
    if let Err(error) = outcome {
        abort_dialog(generation, false);
        return Err(error);
    }
    Ok(())
}

fn stacked_dialog(build: &mut Builder, cls: &str) -> Result<Promise, JsValue> {
    settle_stacked_current();
    let document = document()?;
    if let Some(old) = document.query_selector("dialog.stacked")?
        && let Ok(old) = old.dyn_into::<HtmlDialogElement>()
    {
        old.close();
    }
    let element = document
        .create_element("dialog")?
        .dyn_into::<HtmlDialogElement>()
        .map_err(|_| JsValue::from_str("a stacked dialog is not a dialog"))?;
    element.set_class_name(format!("{} stacked", cls).trim());
    element.set_tab_index(-1);
    document
        .body()
        .ok_or_else(|| JsValue::from_str("the page has no body"))?
        .append_child(element.as_ref())?;
    Ok(Promise::new(&mut |resolve, reject| {
        if let Err(error) = start_stacked(build, &element, resolve) {
            let _ = reject.call1(&JsValue::NULL, &error);
        }
    }))
}

fn start_stacked(
    build: &mut Builder,
    element: &HtmlDialogElement,
    resolve: Function,
) -> Result<(), JsValue> {
    let generation = next_generation();
    let box_ = element.clone();
    let done = Closure::<dyn FnMut(JsValue)>::new(move |value: JsValue| {
        settle_stacked(generation, value);
    });
    let done_function: Function = done.as_ref().unchecked_ref::<Function>().clone();
    STACKED.with(|slot| {
        *slot.borrow_mut() = Some(Dialog {
            element: element.clone(),
            generation,
            resolve,
            done,
            listeners: Vec::new(),
        });
    });
    let outcome = (|| -> Result<(), JsValue> {
        let close = {
            let box_ = box_.clone();
            Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
                if !box_.open() {
                    settle_stacked(generation, JsValue::NULL);
                }
            })
        };
        dialog_add(
            generation,
            true,
            Listener::new(element.as_ref(), "close", false, close)?,
        );
        let mut built = Vec::new();
        build(element, &done_function, &mut built)?;
        dialog_extend(generation, true, built);
        if !dialog_alive(generation, true) {
            return Ok(());
        }
        let cancel = attach_cancel(element, generation, true)?;
        dialog_add(generation, true, cancel);
        for listener in attach_outside(element, generation, true)? {
            dialog_add(generation, true, listener);
        }
        if !dialog_alive(generation, true) {
            return Ok(());
        }
        element.show_modal()?;
        let _ = element.focus();
        Ok(())
    })();
    if let Err(error) = outcome {
        abort_dialog(generation, true);
        return Err(error);
    }
    Ok(())
}

#[wasm_bindgen]
pub fn app_open_dialog(build: &Function, cls: &str) -> Result<Promise, JsValue> {
    let build = build.clone();
    let mut builder = move |element: &HtmlDialogElement,
                            done: &Function,
                            _listeners: &mut Vec<Listener>|
          -> Result<(), JsValue> {
        build
            .call2(&JsValue::NULL, element.unchecked_ref::<JsValue>(), done)
            .map(|_| ())
    };
    open_dialog(&mut builder, cls)
}

fn property(value: &JsValue, key: &str) -> JsValue {
    Reflect::get(value, &JsValue::from_str(key)).unwrap_or(JsValue::UNDEFINED)
}

fn string_property(value: &JsValue, key: &str, fallback: &str) -> String {
    property(value, key)
        .as_string()
        .unwrap_or_else(|| fallback.to_owned())
}

fn append_text(
    document: &Document,
    tag: &str,
    class: &str,
    text: &str,
) -> Result<Element, JsValue> {
    let element = document.create_element(tag)?;
    if !class.is_empty() {
        element.set_class_name(class);
    }
    element.set_text_content(Some(text));
    Ok(element)
}

fn append_child(box_: &HtmlDialogElement, child: &Element) -> Result<(), JsValue> {
    box_.append_child(child.as_ref())?;
    Ok(())
}

fn button(document: &Document, class: &str, text: &str) -> Result<HtmlButtonElement, JsValue> {
    let button = document
        .create_element("button")?
        .dyn_into::<HtmlButtonElement>()
        .map_err(|_| JsValue::from_str("a dialog button is not a button"))?;
    if !class.is_empty() {
        button.set_class_name(class);
    }
    button.set_text_content(Some(text));
    Ok(button)
}

fn append_extra(box_: &HtmlDialogElement, value: &JsValue) -> Result<(), JsValue> {
    if !value.is_truthy() {
        return Ok(());
    }
    if let Some(node) = value.dyn_ref::<Node>() {
        box_.append_child(node)?;
    } else if let Some(text) = value.as_string() {
        let document = document()?;
        box_.append_child(&document.create_text_node(&text))?;
    }
    Ok(())
}

#[wasm_bindgen]
pub fn app_choose(title: &str, text: JsValue, options: JsValue) -> Result<Promise, JsValue> {
    let title = title.to_owned();
    let text = text.clone();
    let options = options.clone();
    let mut build = move |box_: &HtmlDialogElement,
                          done: &Function,
                          listeners: &mut Vec<Listener>|
          -> Result<(), JsValue> {
        let document = document()?;
        append_child(box_, &append_text(&document, "h2", "", &title)?)?;
        if text.is_truthy() {
            if let Some(words) = text.as_string() {
                append_child(box_, &append_text(&document, "p", "", &words)?)?;
            } else if let Some(node) = text.dyn_ref::<Node>() {
                box_.append_child(node)?;
            }
        }
        let list = document.create_element("div")?;
        list.set_class_name("choices");
        let options = options
            .clone()
            .dyn_into::<Array>()
            .map_err(|_| JsValue::from_str("dialog options are an array"))?;
        for index in 0..options.length() {
            let option = options.get(index);
            let label = string_property(&option, "label", "");
            let detail = string_property(&option, "detail", "");
            let current = property(&option, "current").is_truthy();
            let choice = button(&document, if current { "current" } else { "" }, &label)?;
            choice.set_type("button");
            if !detail.is_empty() {
                let small = append_text(&document, "small", "", &detail)?;
                choice.append_child(small.as_ref())?;
            }
            let value = property(&option, "value");
            let done_value = done.clone();
            let click = Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
                let _ = done_value.call1(&JsValue::NULL, &value);
            });
            listeners.push(Listener::new(choice.as_ref(), "click", false, click)?);
            list.append_child(choice.as_ref())?;
        }
        append_child(box_, &list)?;
        Ok(())
    };
    open_dialog(&mut build, "")
}

#[wasm_bindgen]
pub fn app_ask_text(
    title: &str,
    text: &str,
    value: &str,
    options: JsValue,
) -> Result<Promise, JsValue> {
    let title = title.to_owned();
    let text = text.to_owned();
    let value = value.to_owned();
    let secret = property(&options, "secret").is_truthy();
    let action = string_property(&options, "action", "OK");
    let mut build = move |box_: &HtmlDialogElement,
                          done: &Function,
                          listeners: &mut Vec<Listener>|
          -> Result<(), JsValue> {
        let document = document()?;
        let form = document.create_element("form")?;
        let input = document
            .create_element("input")?
            .dyn_into::<HtmlInputElement>()
            .map_err(|_| JsValue::from_str("a dialog field is not an input"))?;
        input.set_type(if secret { "password" } else { "text" });
        input.set_value(&value);
        input.set_autocomplete("off");
        input.set_spellcheck(false);
        let row = document.create_element("div")?;
        row.set_class_name("row");
        let cancel = button(&document, "btn", "Cancel")?;
        cancel.set_type("button");
        let cancel_done = done.clone();
        let cancel_click = Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            let _ = cancel_done.call1(&JsValue::NULL, &JsValue::NULL);
        });
        listeners.push(Listener::new(
            cancel.as_ref(),
            "click",
            false,
            cancel_click,
        )?);
        let ok = button(&document, "btn ink", &action)?;
        row.append_child(cancel.as_ref())?;
        row.append_child(ok.as_ref())?;
        let heading = append_text(&document, "h2", "", &title)?;
        let body = append_text(&document, "p", "", &text)?;
        form.append_child(&heading)?;
        form.append_child(&body)?;
        form.append_child(input.as_ref())?;
        form.append_child(&row)?;
        let submit_input = input.clone();
        let submit_done = done.clone();
        let submit = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            event.prevent_default();
            let value = submit_input.value().trim().to_owned();
            let result = if value.is_empty() {
                JsValue::NULL
            } else {
                JsValue::from_str(&value)
            };
            let _ = submit_done.call1(&JsValue::NULL, &result);
        });
        listeners.push(Listener::new(form.as_ref(), "submit", false, submit)?);
        append_child(box_, &form)?;
        let select = input.clone();
        if let Ok(window) = window() {
            let picked = Closure::once_into_js(move || select.select());
            let _ = window
                .set_timeout_with_callback_and_timeout_and_arguments_0(picked.unchecked_ref(), 0);
        }
        Ok(())
    };
    open_dialog(&mut build, "")
}

#[wasm_bindgen]
pub fn app_confirm_dialog(
    title: &str,
    text: &str,
    action: &str,
    options: JsValue,
) -> Result<Promise, JsValue> {
    let title = title.to_owned();
    let text = text.to_owned();
    let action = action.to_owned();
    let danger = property(&options, "danger").is_truthy();
    let extra = property(&options, "extra");
    let mut build = move |box_: &HtmlDialogElement,
                          done: &Function,
                          listeners: &mut Vec<Listener>|
          -> Result<(), JsValue> {
        let document = document()?;
        append_child(box_, &append_text(&document, "h2", "", &title)?)?;
        append_child(box_, &append_text(&document, "p", "", &text)?)?;
        append_extra(box_, &extra)?;
        let row = document.create_element("div")?;
        row.set_class_name("row");
        let cancel = button(&document, "btn", "Cancel")?;
        let cancel_done = done.clone();
        let cancel_click = Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            let _ = cancel_done.call1(&JsValue::NULL, &JsValue::FALSE);
        });
        listeners.push(Listener::new(
            cancel.as_ref(),
            "click",
            false,
            cancel_click,
        )?);
        let ok = button(
            &document,
            if danger { "btn danger" } else { "btn ink" },
            &action,
        )?;
        let ok_done = done.clone();
        let ok_click = Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            let _ = ok_done.call1(&JsValue::NULL, &JsValue::TRUE);
        });
        listeners.push(Listener::new(ok.as_ref(), "click", false, ok_click)?);
        row.append_child(cancel.as_ref())?;
        row.append_child(ok.as_ref())?;
        append_child(box_, &row)?;
        Ok(())
    };
    open_dialog(&mut build, "")
}
