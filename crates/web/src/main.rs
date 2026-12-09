mod chat;
mod dom;

use std::cell::RefCell;
use std::rc::Rc;

use protocol::ServerMsg;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{Document, HtmlTextAreaElement, KeyboardEvent, MessageEvent, WebSocket};

use chat::Chat;
use dom::DomView;

const RECONNECT_DELAY_MS: i32 = 1000;

struct Page {
    chat: Chat<DomView>,
    input: HtmlTextAreaElement,
    socket: Option<WebSocket>,
}

type SharedPage = Rc<RefCell<Page>>;

fn main() {
    let page = Rc::new(RefCell::new(build_page(&window().document().unwrap())));
    install_key_handler(&page);
    connect(&page);
    page.borrow().input.focus().ok();
}

fn window() -> web_sys::Window {
    web_sys::window().unwrap()
}

fn build_page(document: &Document) -> Page {
    let by_id = |id: &str| {
        document
            .get_element_by_id(id)
            .unwrap_or_else(|| panic!("#{id} missing"))
    };
    let view = DomView::new(document.clone(), by_id("log"), by_id("status"));
    Page {
        chat: Chat::new(view),
        input: by_id("input").dyn_into().unwrap(),
        socket: None,
    }
}

fn install_key_handler(page: &SharedPage) {
    let handler_page = page.clone();
    let on_key = Closure::<dyn FnMut(KeyboardEvent)>::new(move |event: KeyboardEvent| {
        if chat::is_submit_key(&event.key(), event.shift_key(), event.is_composing()) {
            event.prevent_default();
            submit(&handler_page.borrow());
        }
    });
    let input = &page.borrow().input;
    input
        .add_event_listener_with_callback("keydown", on_key.as_ref().unchecked_ref())
        .unwrap();
    on_key.forget();
}

fn submit(page: &Page) {
    let Some(socket) = &page.socket else { return };
    let open = socket.ready_state() == WebSocket::OPEN;
    if let Some(message) = page.chat.submission(open, page.input.value())
        && socket.send_with_str(&message).is_ok()
    {
        page.input.set_value("");
    }
}

fn connect(page: &SharedPage) {
    let location = window().location();
    let url = chat::socket_url(
        &location.protocol().unwrap_or_default(),
        &location.host().unwrap(),
    );
    let Ok(socket) = WebSocket::new(&url) else {
        return schedule_reconnect(page);
    };
    on_open(&socket, page);
    on_message(&socket, page);
    on_close(&socket, page);
    page.borrow_mut().socket = Some(socket);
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
        let Some(text) = event.data().as_string() else {
            return;
        };
        match serde_json::from_str::<ServerMsg>(&text) {
            Ok(message) => page.borrow_mut().chat.handle(message),
            Err(error) => web_sys::console::warn_1(&format!("bad message: {error}").into()),
        }
    });
    socket.set_onmessage(Some(callback.as_ref().unchecked_ref()));
    callback.forget();
}

fn on_close(socket: &WebSocket, page: &SharedPage) {
    let page = page.clone();
    let closed = socket.clone();
    let callback = Closure::<dyn FnMut()>::new(move || {
        if should_reconnect(&page.borrow(), &closed) {
            page.borrow_mut().chat.disconnected();
            schedule_reconnect(&page);
        }
    });
    socket.set_onclose(Some(callback.as_ref().unchecked_ref()));
    callback.forget();
}

fn should_reconnect(page: &Page, closed: &WebSocket) -> bool {
    page.socket.as_ref() == Some(closed) && page.chat.should_reconnect()
}

fn schedule_reconnect(page: &SharedPage) {
    let page = page.clone();
    let callback = Closure::once_into_js(move || connect(&page));
    window()
        .set_timeout_with_callback_and_timeout_and_arguments_0(
            callback.unchecked_ref(),
            RECONNECT_DELAY_MS,
        )
        .unwrap();
}
