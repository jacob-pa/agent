mod dom;
mod runner_address;

use std::cell::RefCell;
use std::rc::Rc;

use frontend::page::Chat;
use protocol::ServerMsg;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{Document, HtmlTextAreaElement, KeyboardEvent, MessageEvent, WebSocket};

use dom::DomView;

const RECONNECT_DELAY_MS: i32 = 1000;

struct Page {
    chat: Chat<DomView>,
    input: HtmlTextAreaElement,
    runner_url: String,
    socket: Option<WebSocket>,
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
    wasm_bindgen_futures::spawn_local(find_runner_and_connect(page.clone()));
    page.borrow().input.focus()
}

async fn find_runner_and_connect(page: SharedPage) {
    match runner_address::runner_url().await {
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
    let view = DomView::new(document.clone(), by_id("log")?, by_id("status")?);
    let input = by_id("input")?
        .dyn_into()
        .map_err(|_| JsValue::from("#input is not a text area"))?;
    Ok(Page {
        chat: Chat::new(view),
        input,
        runner_url: String::new(),
        socket: None,
    })
}

fn install_key_handler(page: &SharedPage) -> Result<(), JsValue> {
    let handler_page = page.clone();
    let on_key = Closure::<dyn FnMut(KeyboardEvent)>::new(move |event: KeyboardEvent| {
        if frontend::page::is_submit_key(&event.key(), event.shift_key(), event.is_composing()) {
            event.prevent_default();
            submit(&handler_page.borrow());
        }
    });
    let input = &page.borrow().input;
    input.add_event_listener_with_callback("keydown", on_key.as_ref().unchecked_ref())?;
    on_key.forget();
    Ok(())
}

fn submit(page: &Page) {
    let Some(socket) = &page.socket else { return };
    let open = socket.ready_state() == WebSocket::OPEN;
    match page.chat.submission(open, page.input.value()) {
        Ok(Some(message)) => send(page, socket, &message),
        Ok(None) => {}
        Err(error) => report("encoding the message", &error.to_string().into()),
    }
}

fn send(page: &Page, socket: &WebSocket, message: &str) {
    match socket.send_with_str(message) {
        Ok(()) => page.input.set_value(""),
        Err(error) => report("sending the message", &error),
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
    on_open(&socket, page);
    on_message(&socket, page);
    on_close(&socket, page);
    page.borrow_mut().socket = Some(socket);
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
