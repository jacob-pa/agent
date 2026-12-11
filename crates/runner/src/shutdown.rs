use core::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    Detached,
    Shutdown(Shutdown),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shutdown {
    Stop,
    Restart { after_seconds: u32 },
}

impl fmt::Display for Shutdown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Shutdown::Stop => write!(f, "Shutting down."),
            Shutdown::Restart { after_seconds: 0 } => write!(f, "Restarting."),
            Shutdown::Restart { after_seconds } => {
                write!(f, "Sleeping for {after_seconds} seconds, then restarting.")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;

    use super::*;

    #[test]
    fn stopping_says_so() {
        assert_eq!(Shutdown::Stop.to_string(), "Shutting down.");
    }

    #[test]
    fn restarting_at_once_says_so() {
        let restart = Shutdown::Restart { after_seconds: 0 };
        assert_eq!(restart.to_string(), "Restarting.");
    }

    #[test]
    fn restarting_later_says_how_long_it_sleeps() {
        let restart = Shutdown::Restart { after_seconds: 60 };
        assert_eq!(
            restart.to_string(),
            "Sleeping for 60 seconds, then restarting."
        );
    }
}
