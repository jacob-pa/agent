use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;

use crate::platform::chip::LinkAnswer;
use crate::platform::scanner::ScanAnswer;

// The Wi-Fi task owns the controller, so anything that needs it is asked of that task.
pub struct RadioRequests {
    pub scans: Requests<ScanAnswer>,
    pub links: Requests<LinkAnswer>,
}

impl RadioRequests {
    pub const fn new() -> Self {
        Self {
            scans: Requests::new(),
            links: Requests::new(),
        }
    }
}

pub struct Requests<Answer> {
    asked: Signal<CriticalSectionRawMutex, ()>,
    answered: Signal<CriticalSectionRawMutex, Answer>,
}

impl<Answer> Requests<Answer> {
    const fn new() -> Self {
        Self {
            asked: Signal::new(),
            answered: Signal::new(),
        }
    }

    pub async fn next(&self) {
        self.asked.wait().await;
    }

    pub fn answer(&self, answer: Answer) {
        self.answered.signal(answer);
    }

    pub async fn ask(&self) -> Answer {
        self.answered.reset();
        self.asked.signal(());
        self.answered.wait().await
    }
}
