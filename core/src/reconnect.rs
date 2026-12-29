//! Decides when to connect to the Wi-Fi again. It never gives up.
//!
//! The firmware reports what happened and carries out the returned action.
//! Every state except `Off` and `Online` has a running timer, so a missing or lost
//! Wi-Fi event cannot stop the reconnecting.

use std::time::Duration;

pub const FIRST_DELAY: Duration = Duration::from_secs(1);
pub const LONGEST_DELAY: Duration = Duration::from_secs(120);
/// Time for one attempt until the device has an IP address.
pub const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Not supposed to connect
    Off,
    /// Waiting for the next attempt
    Waiting,
    /// Connecting, or connected but still without an IP address
    Connecting,
    /// Connected with an IP address
    Online,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Connect from now on. The Wi-Fi driver is running.
    Start,
    /// Disconnect and stay so.
    Stop,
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
    /// Drop a connection that may still exist and stop the timer.
    Disconnect,
}

#[derive(Debug)]
pub struct Reconnect {
    state: State,
    next_delay: Duration,
}

impl Default for Reconnect {
    fn default() -> Self {
        Self {
            state: State::Off,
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
            (State::Off, Event::Start) | (State::Waiting, Event::Timer) => {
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
            (State::Waiting | State::Connecting | State::Online, Event::Stop) => {
                *self = Self::default();
                Some(Action::Disconnect)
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
        assert_eq!(wifi.handle(Event::Start), CONNECT);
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
        wifi.handle(Event::Start);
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
        wifi.handle(Event::Start);
        assert_eq!(wifi.handle(Event::Timer), wait(1));
        // Caused by dropping the connection, must not count as another failure.
        assert_eq!(wifi.handle(Event::Disconnected), None);
        assert_eq!(wifi.handle(Event::Timer), CONNECT);
        assert_eq!(wifi.handle(Event::Timer), wait(2));
    }

    #[test]
    fn lost_ip_address_gets_time_to_return() {
        let mut wifi = Reconnect::default();
        wifi.handle(Event::Start);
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
    fn stop_ends_everything_until_the_next_start() {
        let mut wifi = Reconnect::default();
        assert_eq!(wifi.handle(Event::Stop), None);
        for before in [
            &[Event::Start][..],
            &[Event::Start, Event::GotIp],
            &[Event::Start, Event::Disconnected],
        ] {
            for &event in before {
                wifi.handle(event);
            }
            assert_eq!(wifi.handle(Event::Stop), Some(Action::Disconnect));
            for late in [Event::Disconnected, Event::Timer, Event::GotIp] {
                assert_eq!(wifi.handle(late), None);
            }
            assert_eq!(wifi.state(), State::Off);
        }
        // Starts again with the shortest delay.
        assert_eq!(wifi.handle(Event::Start), CONNECT);
        assert_eq!(wifi.handle(Event::Disconnected), wait(1));
    }

    #[test]
    fn renewed_address_changes_nothing() {
        let mut wifi = Reconnect::default();
        wifi.handle(Event::Start);
        wifi.handle(Event::GotIp);
        assert_eq!(wifi.handle(Event::GotIp), None);
        assert_eq!(wifi.handle(Event::Timer), None);
        assert_eq!(wifi.state(), State::Online);
    }
}
