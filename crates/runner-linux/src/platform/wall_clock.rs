use std::time::{SystemTime, UNIX_EPOCH};

use runner::platform::wall_clock::{TimeReading, WallClock};

pub struct SystemClock;

impl WallClock for SystemClock {
    fn read(&self) -> TimeReading {
        reading(SystemTime::now())
    }
}

fn reading(now: SystemTime) -> TimeReading {
    match now.duration_since(UNIX_EPOCH) {
        Ok(since_epoch) => TimeReading::Known {
            unix_seconds: since_epoch.as_secs(),
            source: "the system clock".into(),
        },
        Err(_) => TimeReading::Unknown("the system clock is set before 1970".into()),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn reads_the_system_clock_in_whole_seconds() {
        let now = UNIX_EPOCH + Duration::from_millis(1_796_972_400_900);
        assert_eq!(
            reading(now),
            TimeReading::Known {
                unix_seconds: 1_796_972_400,
                source: "the system clock".into(),
            }
        );
    }

    #[test]
    fn a_clock_set_before_1970_is_not_trusted() {
        let now = UNIX_EPOCH - Duration::from_secs(1);
        assert_eq!(
            reading(now),
            TimeReading::Unknown("the system clock is set before 1970".into())
        );
    }

    #[test]
    fn the_system_clock_is_known_now() {
        assert!(matches!(SystemClock.read(), TimeReading::Known { .. }));
    }
}
