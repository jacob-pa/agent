//! The chat page: Rust compiled to wasm with web-sys and built with `trunk`, which connects
//! straight to the runner's WebSocket.
//!
//! The chat logic ([`page`], behind a `View` trait) and the client ([`page_client`], behind a
//! `Socket` trait) are plain Rust and tested on the host. [`browser`] and this file hold the
//! browser bindings.

mod browser;
mod page;
mod page_client;

use std::cell::RefCell;
use std::rc::Rc;

use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{
    BinaryType, Document, Element, HtmlTextAreaElement, KeyboardEvent, MessageEvent, WebSocket,
};

use browser::dom::DomView;
use page::{Chat, Enter};

const RECONNECT_DELAY_MS: i32 = 1000;
const END_BUTTON: usize = 0;
const RESET_BUTTON: usize = 1;

struct Page {
    chat: Chat<DomView, WebSocket>,
    input: HtmlTextAreaElement,
    buttons: [Element; 2],
    runner_url: String,
}

type SharedPage = Rc<RefCell<Page>>;

fn main() {
    if let Err(error) = start() {
        report("the chat page failed to start", &error);
    }
}

fn start() -> Result<(), JsValue> {
    let document = window()?
        .document()
        .ok_or_else(|| JsValue::from("the page has no document"))?;
    let page = Rc::new(RefCell::new(build_page(&document)?));
    install_key_handler(&page)?;
    install_button(&page, END_BUTTON, page::CONFIRM_END, end_session)?;
    install_button(&page, RESET_BUTTON, page::CONFIRM_RESET, |page| {
        page.chat.reset()
    })?;
    wasm_bindgen_futures::spawn_local(find_runner_and_connect(page.clone()));
    page.borrow().input.focus()
}

async fn find_runner_and_connect(page: SharedPage) {
    match browser::runner_address::runner_url().await {
        Ok(url) => {
            page.borrow_mut().runner_url = url;
            connect(&page);
        }
        Err(error) => {
            report("finding the runner", &error);
            let message = format!("Cannot find the runner: {}", describe(&error));
            page.borrow_mut().chat.failed(&message);
        }
    }
}

fn describe(error: &JsValue) -> String {
    error.as_string().unwrap_or_else(|| format!("{error:?}"))
}

fn report(context: &str, error: &JsValue) {
    web_sys::console::error_2(&format!("{context}:").into(), error);
}

fn window() -> Result<web_sys::Window, JsValue> {
    web_sys::window().ok_or_else(|| JsValue::from("no browser window"))
}

fn build_page(document: &Document) -> Result<Page, JsValue> {
    let by_id = |id: &str| {
        document
            .get_element_by_id(id)
            .ok_or_else(|| JsValue::from(format!("#{id} missing")))
    };
    let view = DomView::new(
        document.clone(),
        by_id("log")?,
        by_id("queued")?,
        by_id("status")?,
    );
    let input = by_id("input")?
        .dyn_into()
        .map_err(|_| JsValue::from("#input is not a text area"))?;
    Ok(Page {
        chat: Chat::new(view),
        input,
        buttons: [by_id("end")?, by_id("reset")?],
        runner_url: String::new(),
    })
}

fn install_button(
    page: &SharedPage,
    button: usize,
    question: &'static str,
    action: fn(&mut Page),
) -> Result<(), JsValue> {
    let handler_page = page.clone();
    let on_click = Closure::<dyn FnMut()>::new(move || {
        if confirmed(question) {
            action(&mut handler_page.borrow_mut());
        }
    });
    let element = &page.borrow().buttons[button];
    element.add_event_listener_with_callback("click", on_click.as_ref().unchecked_ref())?;
    on_click.forget();
    Ok(())
}

fn confirmed(question: &str) -> bool {
    window()
        .and_then(|window| window.confirm_with_message(question))
        .unwrap_or(false)
}

// Browsers let a script close only a tab a script opened, so otherwise the page stays, saying the session ended.
fn end_session(page: &mut Page) {
    if !page.chat.end_session() {
        return;
    }
    page.input.set_disabled(true);
    for button in &page.buttons {
        let _ = button.set_attribute("disabled", "");
    }
    if let Ok(window) = window() {
        let _ = window.close();
    }
}

fn install_key_handler(page: &SharedPage) -> Result<(), JsValue> {
    let handler_page = page.clone();
    let on_key = Closure::<dyn FnMut(KeyboardEvent)>::new(move |event: KeyboardEvent| {
        let (shift, alt) = (event.shift_key(), event.alt_key());
        let page = &mut handler_page.borrow_mut();
        match page::enter_key(&event.key(), shift, alt, event.is_composing()) {
            Some(Enter::Send) => {
                event.prevent_default();
                submit(page);
            }
            Some(Enter::NewLine) => {
                event.prevent_default();
                insert_new_line(&page.input);
            }
            None => {}
        }
    });
    let input = &page.borrow().input;
    input.add_event_listener_with_callback("keydown", on_key.as_ref().unchecked_ref())?;
    on_key.forget();
    Ok(())
}

// Browsers type nothing for Alt+Enter, so the page inserts the new line itself, for Shift+Enter too.
fn insert_new_line(input: &HtmlTextAreaElement) {
    let inserted = input.selection_start().and_then(|start| {
        let start = start.unwrap_or(0);
        let end = input.selection_end()?.unwrap_or(start);
        input.set_range_text_with_start_and_end_and_mode("\n", start, end, "end")
    });
    if let Err(error) = inserted {
        report("inserting a new line", &error);
    }
}

fn submit(page: &mut Page) {
    if page.chat.submit(&page.input.value()) {
        page.input.set_value("");
    }
}

fn connect(page: &SharedPage) {
    if let Err(error) = open_socket(page) {
        report("connecting to the runner", &error);
        schedule_reconnect(page);
    }
}

fn open_socket(page: &SharedPage) -> Result<(), JsValue> {
    let socket = WebSocket::new(&page.borrow().runner_url)?;
    socket.set_binary_type(BinaryType::Arraybuffer);
    let connection = page.borrow_mut().chat.connect(socket.clone());
    on_open(&socket, page);
    on_message(&socket, page);
    on_close(&socket, page, connection);
    Ok(())
}

fn on_open(socket: &WebSocket, page: &SharedPage) {
    let page = page.clone();
    let callback = Closure::<dyn FnMut()>::new(move || page.borrow_mut().chat.connected());
    socket.set_onopen(Some(callback.as_ref().unchecked_ref()));
    callback.forget();
}

fn on_message(socket: &WebSocket, page: &SharedPage) {
    let page = page.clone();
    let callback = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
        let Ok(buffer) = event.data().dyn_into::<js_sys::ArrayBuffer>() else {
            return;
        };
        let bytes = js_sys::Uint8Array::new(&buffer).to_vec();
        if let Err(error) = page.borrow_mut().chat.receive(&bytes) {
            web_sys::console::warn_1(&format!("bad message: {error}").into());
        }
    });
    socket.set_onmessage(Some(callback.as_ref().unchecked_ref()));
    callback.forget();
}

fn on_close(socket: &WebSocket, page: &SharedPage, connection: u32) {
    let page = page.clone();
    let callback = Closure::<dyn FnMut()>::new(move || {
        let reconnect = page.borrow_mut().chat.closed(connection);
        if reconnect {
            schedule_reconnect(&page);
        }
    });
    socket.set_onclose(Some(callback.as_ref().unchecked_ref()));
    callback.forget();
}

fn schedule_reconnect(page: &SharedPage) {
    if let Err(error) = try_schedule_reconnect(page) {
        report("scheduling a reconnect", &error);
    }
}

fn try_schedule_reconnect(page: &SharedPage) -> Result<(), JsValue> {
    let page = page.clone();
    let callback = Closure::once_into_js(move || connect(&page));
    window()?.set_timeout_with_callback_and_timeout_and_arguments_0(
        callback.unchecked_ref(),
        RECONNECT_DELAY_MS,
    )?;
    Ok(())
}
