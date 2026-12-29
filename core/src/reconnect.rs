//! Decides when to connect to the Wi-Fi again. It never gives up.
//!
//! The firmware reports what happened and carries out the returned action.
//! Every state except `Online` has a running timer, so a missing or lost
//! Wi-Fi event cannot stop the reconnecting.

use std::time::Duration;

pub const FIRST_DELAY: Duration = Duration::from_secs(1);
pub const LONGEST_DELAY: Duration = Duration::from_secs(120);
/// Time for one attempt until the device has an IP address.
pub const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Waiting for the next attempt
    Waiting,
    /// Connecting, or connected but still without an IP address
    Connecting,
    /// Connected with an IP address
    Online,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// The Wi-Fi driver is running.
    Started,
    /// The connection was lost or could not be established.
    Disconnected,
    GotIp,
    LostIp,
    /// The timer set by the last action has expired.
    Timer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Start an attempt and set the timer. If starting fails, report `Disconnected`.
    Connect { timeout: Duration },
    /// Drop a connection that may still exist and set the timer.
    Wait { delay: Duration },
    /// Keep the connection and set the timer.
    AwaitIp { timeout: Duration },
    /// Stop the timer.
    StopTimer,
}

#[derive(Debug)]
pub struct Reconnect {
    state: State,
    next_delay: Duration,
}

impl Default for Reconnect {
    fn default() -> Self {
        Self {
            state: State::Waiting,
            next_delay: FIRST_DELAY,
        }
    }
}

impl Reconnect {
    pub fn state(&self) -> State {
        self.state
    }

    pub fn handle(&mut self, event: Event) -> Option<Action> {
        match (self.state, event) {
            (State::Waiting, Event::Started | Event::Timer) => {
                self.state = State::Connecting;
                Some(Action::Connect {
                    timeout: ATTEMPT_TIMEOUT,
                })
            }
            (State::Connecting | State::Online, Event::Disconnected)
            | (State::Connecting, Event::Timer) => {
                self.state = State::Waiting;
                let delay = self.next_delay;
                self.next_delay = (delay * 2).min(LONGEST_DELAY);
                Some(Action::Wait { delay })
            }
            // Only an IP address proves that the network works. An access point
            // that accepts and then drops the device keeps the longer delays.
            (State::Connecting, Event::GotIp) => {
                self.state = State::Online;
                self.next_delay = FIRST_DELAY;
                Some(Action::StopTimer)
            }
            (State::Online, Event::LostIp) => {
                self.state = State::Connecting;
                Some(Action::AwaitIp {
                    timeout: ATTEMPT_TIMEOUT,
                })
            }
            // Late or repeated events, for example the disconnect that `Wait` causes.
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONNECT: Option<Action> = Some(Action::Connect {
        timeout: ATTEMPT_TIMEOUT,
    });

    fn wait(seconds: u64) -> Option<Action> {
        Some(Action::Wait {
            delay: Duration::from_secs(seconds),
        })
    }

    #[test]
    fn delays_double_up_to_two_minutes_and_never_end() {
        let mut wifi = Reconnect::default();
        assert_eq!(wifi.handle(Event::Started), CONNECT);
        for seconds in [1, 2, 4, 8, 16, 32, 64, 120, 120, 120] {
            assert_eq!(wifi.handle(Event::Disconnected), wait(seconds));
            assert_eq!(wifi.handle(Event::Timer), CONNECT);
        }
        for _ in 0..100_000 {
            assert_eq!(wifi.handle(Event::Disconnected), wait(120));
            assert_eq!(wifi.handle(Event::Timer), CONNECT);
        }
    }

    #[test]
    fn success_resets_the_delay() {
        let mut wifi = Reconnect::default();
        wifi.handle(Event::Started);
        for _ in 0..5 {
            wifi.handle(Event::Disconnected);
            wifi.handle(Event::Timer);
        }
        assert_eq!(wifi.handle(Event::GotIp), Some(Action::StopTimer));
        assert_eq!(wifi.state(), State::Online);
        assert_eq!(wifi.handle(Event::Disconnected), wait(1));
    }

    #[test]
    fn attempt_without_ip_address_is_repeated() {
        let mut wifi = Reconnect::default();
        wifi.handle(Event::Started);
        assert_eq!(wifi.handle(Event::Timer), wait(1));
        // Caused by dropping the connection, must not count as another failure.
        assert_eq!(wifi.handle(Event::Disconnected), None);
        assert_eq!(wifi.handle(Event::Timer), CONNECT);
        assert_eq!(wifi.handle(Event::Timer), wait(2));
    }

    #[test]
    fn lost_ip_address_gets_time_to_return() {
        let mut wifi = Reconnect::default();
        wifi.handle(Event::Started);
        wifi.handle(Event::GotIp);
        assert_eq!(
            wifi.handle(Event::LostIp),
            Some(Action::AwaitIp {
                timeout: ATTEMPT_TIMEOUT
            })
        );
        assert_eq!(wifi.handle(Event::GotIp), Some(Action::StopTimer));
        wifi.handle(Event::LostIp);
        assert_eq!(wifi.handle(Event::Timer), wait(1));
    }

    #[test]
    fn renewed_address_changes_nothing() {
        let mut wifi = Reconnect::default();
        wifi.handle(Event::Started);
        wifi.handle(Event::GotIp);
        assert_eq!(wifi.handle(Event::GotIp), None);
        assert_eq!(wifi.handle(Event::Timer), None);
        assert_eq!(wifi.state(), State::Online);
    }
}
