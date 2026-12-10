use std::cell::RefCell;
use std::string::{String, ToString};
use std::vec::Vec;

std::thread_local! {
    static RECORDS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

struct Capture;

impl log::Log for Capture {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }

    fn log(&self, record: &log::Record) {
        let line = std::format!("{} {}", record.level(), record.args());
        RECORDS.with(|records| records.borrow_mut().push(line));
    }

    fn flush(&self) {}
}

static CAPTURE: Capture = Capture;

pub fn capture() {
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| {
        log::set_logger(&CAPTURE).unwrap();
        log::set_max_level(log::LevelFilter::Trace);
    });
    RECORDS.with(|records| records.borrow_mut().clear());
}

pub fn records() -> Vec<String> {
    RECORDS.with(|records| records.borrow().clone())
}

pub fn logged(line: &str) -> bool {
    records().contains(&line.to_string())
}
