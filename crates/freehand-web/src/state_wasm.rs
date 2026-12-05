//! The native page's saved UI state: the `Storage.prototype` seam, the debounce timer, the save
//! fetch and the desktop recovery hooks around [`crate::ui_state`].
//!
//! The model decides what to mirror, merge and retry; this module supplies the browser effects.
//! A WebAssembly closure cannot see a method's `this`, so `loader.js` wraps the three
//! `Storage.prototype` methods with functions that forward the receiver and the stringified
//! arguments here; every other decision stays in Rust.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, future_to_promise};
use web_sys::{
    AbortController, CustomEvent, CustomEventInit, RequestInit, Response, Storage, StorageEvent,
    Window,
};

use crate::ui_state::{
    DEBOUNCE_MS, DESKTOP_BACKUP_ERROR, REQUEST_TIMEOUT_MS, RETRY_MS, STATE_ENDPOINT,
};
use crate::workbench_wasm::{FlushKind, FlushStep, SavedState};

thread_local! {
    static INSTALLED: Cell<bool> = const { Cell::new(false) };
}

/// Install the page's saved-state seam after `window.freehandSavedState` exists and before the page's
/// own scripts run. `adapters` supplies the three receiver-forwarding wrappers from `loader.js`.
#[wasm_bindgen]
pub fn install_saved_state(adapters: JsValue) -> Result<(), JsValue> {
    if INSTALLED.with(Cell::get) {
        return Ok(());
    }
    let window = window()?;
    let document = window
        .document()
        .ok_or_else(|| JsValue::from_str("the page has no document"))?;
    let saved = js_sys::Reflect::get(&window, &JsValue::from_str("freehandSavedState"))?;
    let saved: JsValue = if saved.is_truthy() {
        saved
    } else {
        js_sys::Object::new().into()
    };
    let state = SavedState::new(saved)?;
    let driver = Rc::new(RefCell::new(Driver {
        state,
        timer: None,
        flight: None,
    }));
    let internal = Rc::new(Cell::new(false));
    let local = window.local_storage().ok().flatten();

    let prototype = storage_prototype(&window)?;
    let native = NativeStorage::read(&prototype)?;
    install_storage_methods(
        &prototype,
        &native,
        &adapters,
        &driver,
        &internal,
        local.as_ref(),
    )?;
    install_events(&window, &document, &driver, &internal)?;
    install_retry_interval(&window, &driver)?;
    expose_storage(&window, &driver)?;
    backup(&driver, &window);
    report(&driver);
    INSTALLED.with(|installed| installed.set(true));
    Ok(())
}

struct Driver {
    state: SavedState,
    timer: Option<(i32, Closure<dyn FnMut()>)>,
    flight: Option<js_sys::Promise>,
}

struct NativeStorage {
    get: js_sys::Function,
    set: js_sys::Function,
    remove: js_sys::Function,
}

impl NativeStorage {
    fn read(prototype: &js_sys::Object) -> Result<Self, JsValue> {
        Ok(Self {
            get: prototype_method(prototype, "getItem")?,
            set: prototype_method(prototype, "setItem")?,
            remove: prototype_method(prototype, "removeItem")?,
        })
    }
}

fn window() -> Result<Window, JsValue> {
    web_sys::window().ok_or_else(|| JsValue::from_str("the page has no window"))
}

fn prototype_method(prototype: &js_sys::Object, name: &str) -> Result<js_sys::Function, JsValue> {
    js_sys::Reflect::get(prototype, &JsValue::from_str(name))?
        .dyn_into()
        .map_err(|_| JsValue::from_str(&format!("Storage.prototype.{name} is not a function")))
}

fn storage_prototype(window: &Window) -> Result<js_sys::Object, JsValue> {
    let constructor = js_sys::Reflect::get(window, &JsValue::from_str("Storage"))?
        .dyn_into::<js_sys::Function>()
        .map_err(|_| JsValue::from_str("the page has no Storage constructor"))?;
    js_sys::Reflect::get(&constructor, &JsValue::from_str("prototype"))?
        .dyn_into()
        .map_err(|_| JsValue::from_str("Storage has no prototype"))
}

/// Wrap a Rust handler into the JavaScript method shape `loader.js` builds for the prototype.
fn adapter(adapters: &JsValue, name: &str, handler: &JsValue) -> Result<js_sys::Function, JsValue> {
    let factory = js_sys::Reflect::get(adapters, &JsValue::from_str(name))?;
    let factory: js_sys::Function = factory
        .dyn_into()
        .map_err(|_| JsValue::from_str("the saved-state adapters are incomplete"))?;
    factory.call1(&JsValue::UNDEFINED, handler)?.dyn_into()
}

fn install_storage_methods(
    prototype: &js_sys::Object,
    native: &NativeStorage,
    adapters: &JsValue,
    driver: &Rc<RefCell<Driver>>,
    internal: &Rc<Cell<bool>>,
    local: Option<&Storage>,
) -> Result<(), JsValue> {
    let get_handler = {
        let driver = Rc::clone(driver);
        let internal = Rc::clone(internal);
        let local = local.cloned();
        let native_get = native.get.clone();
        Closure::<dyn FnMut(JsValue, JsValue) -> Result<JsValue, JsValue>>::new(
            move |receiver: JsValue, key: JsValue| {
                let ours = local
                    .as_ref()
                    .is_some_and(|local| js_sys::Object::is(&receiver, local));
                if ours && !internal.get() {
                    let name = key.as_string().unwrap_or_default();
                    internal.set(true);
                    let value = driver.borrow().state.get(&name);
                    internal.set(false);
                    if let Some(value) = value {
                        return Ok(JsValue::from_str(&value));
                    }
                }
                native_get.call1(&receiver, &key)
            },
        )
    };
    let set_handler = {
        let driver = Rc::clone(driver);
        let internal = Rc::clone(internal);
        let window = window()?;
        let local = local.cloned();
        let native_set = native.set.clone();
        Closure::<dyn FnMut(JsValue, JsValue, JsValue) -> Result<JsValue, JsValue>>::new(
            move |receiver: JsValue, key: JsValue, value: JsValue| {
                let ours = local
                    .as_ref()
                    .is_some_and(|local| js_sys::Object::is(&receiver, local));
                let Some(name) = (ours && !internal.get())
                    .then(|| key.as_string())
                    .flatten()
                    .filter(|name| crate::ui_state::is_mirrored_key(name))
                else {
                    return native_set.call2(&receiver, &key, &value);
                };
                let value = value.as_string().unwrap_or_default();
                internal.set(true);
                let scheduled = driver.borrow_mut().state.set(&name, &value);
                internal.set(false);
                backup(&driver, &window);
                if scheduled {
                    schedule(&driver, &window);
                }
                Ok(JsValue::UNDEFINED)
            },
        )
    };
    let remove_handler = {
        let driver = Rc::clone(driver);
        let internal = Rc::clone(internal);
        let window = window()?;
        let local = local.cloned();
        let native_remove = native.remove.clone();
        Closure::<dyn FnMut(JsValue, JsValue) -> Result<JsValue, JsValue>>::new(
            move |receiver: JsValue, key: JsValue| {
                let ours = local
                    .as_ref()
                    .is_some_and(|local| js_sys::Object::is(&receiver, local));
                let Some(name) = (ours && !internal.get())
                    .then(|| key.as_string())
                    .flatten()
                    .filter(|name| crate::ui_state::is_mirrored_key(name))
                else {
                    return native_remove.call1(&receiver, &key);
                };
                internal.set(true);
                let scheduled = driver.borrow_mut().state.remove(&name);
                internal.set(false);
                backup(&driver, &window);
                if scheduled {
                    schedule(&driver, &window);
                }
                Ok(JsValue::UNDEFINED)
            },
        )
    };

    let wrapper = adapter(adapters, "getItem", get_handler.as_ref())?;
    js_sys::Reflect::set(prototype, &JsValue::from_str("getItem"), wrapper.as_ref())?;
    get_handler.forget();
    let wrapper = adapter(adapters, "setItem", set_handler.as_ref())?;
    js_sys::Reflect::set(prototype, &JsValue::from_str("setItem"), wrapper.as_ref())?;
    set_handler.forget();
    let wrapper = adapter(adapters, "removeItem", remove_handler.as_ref())?;
    js_sys::Reflect::set(
        prototype,
        &JsValue::from_str("removeItem"),
        wrapper.as_ref(),
    )?;
    remove_handler.forget();
    Ok(())
}

fn install_events(
    window: &Window,
    document: &web_sys::Document,
    driver: &Rc<RefCell<Driver>>,
    internal: &Rc<Cell<bool>>,
) -> Result<(), JsValue> {
    let changed = {
        let driver = Rc::clone(driver);
        let internal = Rc::clone(internal);
        Closure::<dyn FnMut(StorageEvent)>::new(move |event: StorageEvent| {
            let Some(key) = event.key() else {
                return;
            };
            if key.is_empty() {
                return;
            }
            internal.set(true);
            driver
                .borrow_mut()
                .state
                .storage_changed(&key, event.new_value());
            internal.set(false);
        })
    };
    window.add_event_listener_with_callback("storage", changed.as_ref().unchecked_ref())?;
    changed.forget();

    let pagehide = {
        let driver = Rc::clone(driver);
        let window = window.clone();
        Closure::<dyn FnMut(web_sys::Event) -> Result<(), JsValue>>::new(move |_| {
            let draft = js_sys::Reflect::get(&window, &JsValue::from_str("saveDrafts"))?;
            if !draft.is_null() && !draft.is_undefined() {
                draft
                    .dyn_into::<js_sys::Function>()
                    .map_err(|_| JsValue::from_str("saveDrafts is not a function"))?
                    .call0(&window)?;
            }
            let _ = flush_promise(Rc::clone(&driver), true);
            Ok(())
        })
    };
    window.add_event_listener_with_callback("pagehide", pagehide.as_ref().unchecked_ref())?;
    pagehide.forget();

    let hidden = {
        let driver = Rc::clone(driver);
        let document = document.clone();
        Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
            if document.hidden() {
                let _ = flush_promise(Rc::clone(&driver), false);
            }
        })
    };
    document
        .add_event_listener_with_callback("visibilitychange", hidden.as_ref().unchecked_ref())?;
    hidden.forget();

    let online = {
        let driver = Rc::clone(driver);
        Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
            let _ = flush_promise(Rc::clone(&driver), false);
        })
    };
    window.add_event_listener_with_callback("online", online.as_ref().unchecked_ref())?;
    online.forget();
    Ok(())
}

fn install_retry_interval(window: &Window, driver: &Rc<RefCell<Driver>>) -> Result<(), JsValue> {
    let retry = {
        let driver = Rc::clone(driver);
        Closure::<dyn FnMut()>::new(move || {
            let has_error = !driver.borrow().state.error().is_empty();
            if has_error {
                let _ = flush_promise(Rc::clone(&driver), false);
            }
        })
    };
    window.set_interval_with_callback_and_timeout_and_arguments_0(
        retry.as_ref().unchecked_ref(),
        RETRY_MS as i32,
    )?;
    retry.forget();
    Ok(())
}

fn expose_storage(window: &Window, driver: &Rc<RefCell<Driver>>) -> Result<(), JsValue> {
    let storage = js_sys::Object::new();
    let flush = {
        let driver = Rc::clone(driver);
        Closure::<dyn FnMut(JsValue) -> JsValue>::new(move |leaving: JsValue| {
            flush_promise(Rc::clone(&driver), leaving.is_truthy()).into()
        })
    };
    js_sys::Reflect::set(&storage, &JsValue::from_str("flush"), flush.as_ref())?;
    flush.forget();

    let error = {
        let driver = Rc::clone(driver);
        Closure::<dyn FnMut() -> JsValue>::new(move || {
            JsValue::from_str(&driver.borrow().state.error())
        })
    };
    let descriptor = js_sys::Object::new();
    js_sys::Reflect::set(&descriptor, &JsValue::from_str("get"), error.as_ref())?;
    js_sys::Reflect::set(
        &descriptor,
        &JsValue::from_str("enumerable"),
        &JsValue::from_bool(true),
    )?;
    js_sys::Reflect::set(
        &descriptor,
        &JsValue::from_str("configurable"),
        &JsValue::from_bool(true),
    )?;
    js_sys::Object::define_property(&storage, &JsValue::from_str("error"), &descriptor);
    error.forget();
    js_sys::Reflect::set(window, &JsValue::from_str("freehandStorage"), &storage)?;
    Ok(())
}

fn flush_promise(driver: Rc<RefCell<Driver>>, leaving: bool) -> js_sys::Promise {
    future_to_promise(async move {
        let ok = flush_once(driver, leaving).await;
        Ok(JsValue::from_bool(ok))
    })
}

async fn flush_once(driver: Rc<RefCell<Driver>>, leaving: bool) -> bool {
    clear_timer(&driver);
    let waiting = { driver.borrow().flight.clone() };
    if let Some(flight) = waiting {
        if !leaving {
            let ok = JsFuture::from(flight)
                .await
                .ok()
                .and_then(|value| value.as_bool())
                .unwrap_or(false);
            if ok {
                return Box::pin(flush_once(driver, false)).await;
            }
            return false;
        }
        let _ = JsFuture::from(flight).await;
    }
    loop {
        let step = driver.borrow_mut().state.flush_start(leaving);
        match step.kind() {
            FlushKind::Wait => {
                let flight = driver.borrow().flight.clone();
                if let Some(flight) = flight {
                    let _ = JsFuture::from(flight).await;
                    continue;
                }
                return true;
            }
            FlushKind::Idle => {
                let ok = step.ok();
                report(&driver);
                return ok;
            }
            FlushKind::Send => {
                let request = send(Rc::clone(&driver), step);
                driver.borrow_mut().flight = Some(request.clone());
                let ok = JsFuture::from(request.clone())
                    .await
                    .ok()
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false);
                let current = driver.borrow().flight.clone();
                if current.is_some_and(|current| js_sys::Object::is(&current, &request)) {
                    driver.borrow_mut().flight = None;
                }
                if leaving || !ok || !driver.borrow().state.has_pending() {
                    return ok;
                }
            }
        }
    }
}

fn send(driver: Rc<RefCell<Driver>>, step: FlushStep) -> js_sys::Promise {
    future_to_promise(async move {
        let ok = send_once(driver, step).await;
        Ok(JsValue::from_bool(ok))
    })
}

async fn send_once(driver: Rc<RefCell<Driver>>, step: FlushStep) -> bool {
    let seq = step.seq();
    let body = step.body().unwrap_or_default();
    let (ok, error, timed_out) = fetch_save(&body, step.keepalive()).await;
    let finished = driver.borrow_mut().state.finish(seq, ok, error, timed_out);
    if finished.reported() {
        report(&driver);
    }
    if let Some(ack) = finished.ack()
        && let Ok(parsed) = js_sys::JSON::parse(&ack)
        && let Ok(window) = window()
        && let Some(desktop) = desktop(&window)
        && let Some(acknowledge) = desktop_method(&desktop, "ackUIState")
        && let Ok(value) = acknowledge.call1(&desktop, &parsed)
    {
        let _ = JsFuture::from(js_sys::Promise::resolve(&value)).await;
    }
    finished.ok()
}

async fn fetch_save(body: &str, keepalive: bool) -> (bool, Option<String>, bool) {
    let Ok(window) = window() else {
        return (false, Some("Failed to fetch".to_owned()), false);
    };
    let controller = AbortController::new().expect("an AbortController");
    let abort = {
        let controller = controller.clone();
        Closure::<dyn FnMut()>::new(move || controller.abort())
    };
    let timer = window
        .set_timeout_with_callback_and_timeout_and_arguments_0(
            abort.as_ref().unchecked_ref(),
            REQUEST_TIMEOUT_MS as i32,
        )
        .unwrap_or(0);
    let init = RequestInit::new();
    init.set_method("POST");
    init.set_body_opt_str(Some(body));
    init.set_signal(Some(&controller.signal()));
    let headers = js_sys::Object::new();
    let _ = js_sys::Reflect::set(
        &headers,
        &JsValue::from_str("Content-Type"),
        &JsValue::from_str("application/json"),
    );
    init.set_headers(headers.as_ref());
    let _ = js_sys::Reflect::set(
        &init,
        &JsValue::from_str("keepalive"),
        &JsValue::from_bool(keepalive),
    );
    let promise = window.fetch_with_str_and_init(STATE_ENDPOINT, &init);
    let outcome = JsFuture::from(promise).await;
    window.clear_timeout_with_handle(timer);
    drop(abort);
    match outcome {
        Ok(value) => {
            let Ok(response) = value.dyn_into::<Response>() else {
                return (false, Some("Draft storage unavailable".to_owned()), false);
            };
            if response.ok() {
                return (true, None, false);
            }
            let data = match response.json() {
                Ok(promise) => JsFuture::from(promise)
                    .await
                    .unwrap_or_else(|_| js_sys::Object::new().into()),
                Err(_) => js_sys::Object::new().into(),
            };
            let message = js_sys::Reflect::get(&data, &JsValue::from_str("error"))
                .ok()
                .and_then(|error| error.as_string())
                .filter(|error| !error.is_empty())
                .unwrap_or_else(|| "Draft storage unavailable".to_owned());
            (false, Some(message), false)
        }
        Err(failure) => {
            let timed_out = js_sys::Reflect::get(&failure, &JsValue::from_str("name"))
                .ok()
                .and_then(|name| name.as_string())
                .as_deref()
                == Some("AbortError");
            let error = js_sys::Reflect::get(&failure, &JsValue::from_str("message"))
                .ok()
                .and_then(|message| message.as_string());
            (false, error, timed_out)
        }
    }
}

fn desktop(window: &Window) -> Option<JsValue> {
    let desktop = js_sys::Reflect::get(window, &JsValue::from_str("freehandDesktop")).ok()?;
    (!desktop.is_null() && !desktop.is_undefined()).then_some(desktop)
}

fn desktop_method(desktop: &JsValue, name: &str) -> Option<js_sys::Function> {
    js_sys::Reflect::get(desktop, &JsValue::from_str(name))
        .ok()?
        .dyn_into()
        .ok()
}

fn backup(driver: &Rc<RefCell<Driver>>, window: &Window) {
    loop {
        let Some(json) = driver.borrow_mut().state.take_backup_json() else {
            break;
        };
        let Ok(parsed) = js_sys::JSON::parse(&json) else {
            continue;
        };
        let Some(desktop) = desktop(window) else {
            continue;
        };
        let Some(save) = desktop_method(&desktop, "saveUIState") else {
            continue;
        };
        let Ok(value) = save.call1(&desktop, &parsed) else {
            continue;
        };
        let promise = js_sys::Promise::resolve(&value);
        wasm_bindgen_futures::spawn_local(async move {
            if JsFuture::from(promise).await.is_err() {
                dispatch(DESKTOP_BACKUP_ERROR);
            }
        });
    }
}

fn report(driver: &Rc<RefCell<Driver>>) {
    let detail = driver.borrow().state.error();
    dispatch(&detail);
}

fn dispatch(detail: &str) {
    let Ok(window) = window() else {
        return;
    };
    let init = CustomEventInit::new();
    init.set_detail(&JsValue::from_str(detail));
    if let Ok(event) = CustomEvent::new_with_event_init_dict("freehand-storage", &init) {
        let _ = window.dispatch_event(&event);
    }
}

fn schedule(driver: &Rc<RefCell<Driver>>, window: &Window) {
    clear_timer(driver);
    let weak: Weak<RefCell<Driver>> = Rc::downgrade(driver);
    let callback = Closure::<dyn FnMut()>::new(move || {
        if let Some(driver) = weak.upgrade() {
            let _ = flush_promise(driver, false);
        }
    });
    let handle = window
        .set_timeout_with_callback_and_timeout_and_arguments_0(
            callback.as_ref().unchecked_ref(),
            DEBOUNCE_MS as i32,
        )
        .unwrap_or(0);
    driver.borrow_mut().timer = Some((handle, callback));
}

fn clear_timer(driver: &Rc<RefCell<Driver>>) {
    let timer = driver.borrow_mut().timer.take();
    if let Some((handle, _closure)) = timer
        && let Ok(window) = window()
    {
        window.clear_timeout_with_handle(handle);
    }
}
