//! Load saved state before the remaining browser adapters start.

use js_sys::{Array, Promise, Reflect};
use wasm_bindgen::{JsCast, prelude::*};
use wasm_bindgen_futures::JsFuture;
use web_sys::{CustomEvent, CustomEventInit, Document, HtmlScriptElement, HtmlTemplateElement};

use crate::{i18n_wasm, splash, state_wasm};

#[wasm_bindgen]
pub async fn boot_page(adapters: JsValue, status: JsValue) -> Result<(), JsValue> {
    let window = web_sys::window().expect("the page has a window");
    let document = window.document().expect("the page has a document");
    let body = document.body().expect("the page has a body");
    let pending: HtmlTemplateElement = document
        .get_element_by_id("page-scripts")
        .expect("the page declares its scripts")
        .unchecked_into();
    let sources = pending.content().query_selector_all("script")?;
    i18n_wasm::install_i18n();
    splash::start()?;

    let bootstrap = script(&document, &sources, 0)?;
    // The local page still works when saved state cannot be retrieved.
    let loaded = Promise::new(&mut |resolve, _| {
        bootstrap.set_onload(Some(&resolve));
        bootstrap.set_onerror(Some(&resolve));
    });
    body.append_child(&bootstrap)?;
    JsFuture::from(loaded).await?;
    bootstrap.set_onload(None);
    bootstrap.set_onerror(None);
    state_wasm::install_saved_state(adapters)?;

    let loads = Array::new();
    for index in 1..sources.length() {
        let adapter = script(&document, &sources, index)?;
        // Dynamically inserted classic scripts must share their lexical bindings in document order.
        adapter.set_async(false);
        let loaded = Promise::new(&mut |resolve, reject| {
            adapter.set_onload(Some(&resolve));
            adapter.set_onerror(Some(&reject));
        });
        loads.push(&loaded);
        body.append_child(&adapter)?;
    }
    JsFuture::from(Promise::all(&loads)).await?;
    if !Reflect::get(window.as_ref(), &"freehandCommands".into())?.is_truthy() {
        return Err(JsValue::from_str(
            "The browser controls did not initialize.",
        ));
    }
    pending.remove();
    Reflect::set(&status, &"version".into(), &crate::version().into())?;
    Reflect::set(&status, &"ready".into(), &true.into())?;
    let init = CustomEventInit::new();
    init.set_detail(&status);
    let event = CustomEvent::new_with_event_init_dict("freehand:wasm-ready", &init)?;
    window.dispatch_event(&event)?;
    Ok(())
}

fn script(
    document: &Document,
    sources: &web_sys::NodeList,
    index: u32,
) -> Result<HtmlScriptElement, JsValue> {
    let source: HtmlScriptElement = sources
        .item(index)
        .expect("the script is declared")
        .unchecked_into();
    let target: HtmlScriptElement = document.create_element("script")?.unchecked_into();
    target.set_src(&source.src());
    Ok(target)
}
