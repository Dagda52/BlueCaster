//! The channels Bluetooth leaves to Wi-Fi. Which ones is for the caller to
//! choose, who knows the PC's Wi-Fi; this asks on a thread of its own, as
//! the answer may take a while, and hands changes to the controller. The
//! caller is shown what the controller itself makes of the channels: its
//! maps of the stream's link, read every 5 s (bt-engine's details.rs).

use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use bt_config::afh::ControllerHistory;
use bt_stack::Stack;

use crate::state::{Addr, Shared, lock};

/// The Wi-Fi in use changes without a word: asked again this often
const EVERY: Duration = Duration::from_secs(30);
/// Every channel usable: takes back what was set (bit 79 is reserved)
const ALL: [u8; 10] = [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x7F];

/// What the controller is told
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelChoice {
    /// Bit n: Bluetooth channel n may be used
    pub map: [u8; 10],
    pub usable: u32,
    /// The Wi-Fi channels avoided, for the log and the UI
    pub avoided: String,
}

/// Chooses the channels for a policy (`Links::set_afh_policy`)
pub trait ChannelChooser: Send {
    /// None: leave it to the controller. `controller`: its recent maps of
    /// the stream's link.
    fn choose(&mut self, policy: &str, controller: &ControllerHistory) -> Option<ChannelChoice>;
}

impl<F: FnMut(&str, &ControllerHistory) -> Option<ChannelChoice> + Send> ChannelChooser for F {
    fn choose(&mut self, policy: &str, controller: &ControllerHistory) -> Option<ChannelChoice> {
        self(policy, controller)
    }
}

struct State {
    policy: String,
    changed: bool,
    end: bool,
    /// What the controller was told, unless it is to decide alone
    sent: Option<[u8; 10]>,
    history: ControllerHistory,
    /// Whose link `history` is of
    link: Option<Addr>,
}

/// What the thread shares with the stack's, which tells of the link
pub struct Afh {
    state: Mutex<State>,
    wake: Condvar,
}

impl Default for Afh {
    fn default() -> Afh {
        let state = State {
            policy: "auto".into(),
            changed: true,
            end: false,
            sent: None,
            history: ControllerHistory::default(),
            link: None,
        };
        Afh { state: Mutex::new(state), wake: Condvar::new() }
    }
}

impl Afh {
    /// The controller's map of the stream's link to `addr`, with adaptive
    /// hopping on: off, it says nothing about the channels
    pub fn on_map(&self, addr: Addr, map: &[u8; 10]) {
        let mut s = lock(&self.state);
        let s = &mut *s;
        if s.link != Some(addr) {
            s.history.clear();
            s.link = Some(addr);
        }
        s.history.record(map, s.sent.as_ref());
    }

    /// The stream's link is down: the next one may go through other air
    pub fn on_link_down(&self) {
        let mut s = lock(&self.state);
        s.history.clear();
        s.link = None;
    }

    /// The policy to go by and the maps so far, when the policy changed or
    /// time is up. None: the end.
    fn next(&self) -> Option<(String, ControllerHistory)> {
        let idle = |s: &mut State| !s.changed && !s.end;
        let guard = lock(&self.state);
        let (mut s, _) = self.wake.wait_timeout_while(guard, EVERY, idle).unwrap_or_else(|e| e.into_inner());
        s.changed = false;
        (!s.end).then(|| (s.policy.clone(), s.history.clone()))
    }

    /// Notes what the controller is told; false: nothing new
    fn tells(&self, map: Option<[u8; 10]>) -> bool {
        let mut s = lock(&self.state);
        let new = s.sent != map;
        if new {
            s.sent = map;
            s.history.host_changed();
        }
        new
    }
}

pub struct Worker {
    shared: Arc<Shared>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Worker {
    pub fn start(mut chooser: Box<dyn ChannelChooser>, stack: Arc<Stack>, shared: Arc<Shared>) -> Worker {
        let ours = shared.clone();
        let run = move || {
            while let Some((policy, history)) = shared.afh.next() {
                let choice = chooser.choose(&policy, &history);
                shared.stats.with_radio(|r| {
                    r.afh_usable = choice.as_ref().map(|c| c.usable);
                    r.afh_avoided = choice.as_ref().map(|c| c.avoided.clone()).unwrap_or_default();
                });
                let map = choice.as_ref().map(|c| c.map);
                if shared.afh.tells(map) {
                    stack.set_afh_channels(map.unwrap_or(ALL));
                    tracing::info!(
                        "AFH host classification: {}",
                        match &choice {
                            Some(c) => format!("avoid Wi-Fi {} ({} of 79 channels usable)", c.avoided, c.usable),
                            None => "cleared".into(),
                        }
                    );
                }
            }
        };
        let thread = std::thread::Builder::new().name("bt-afh".into()).spawn(run);
        if let Err(e) = &thread {
            tracing::warn!("AFH: no thread ({e}), the controller decides alone");
        }
        Worker { shared: ours, thread: Mutex::new(thread.ok()) }
    }

    pub fn set_policy(&self, policy: &str) {
        let afh = &self.shared.afh;
        let mut s = lock(&afh.state);
        if s.policy != policy {
            tracing::debug!("AFH policy: {:?} -> {policy:?}", s.policy);
            s.policy = policy.into();
            s.changed = true;
            afh.wake.notify_all();
        }
    }

    /// Ends the thread, without waiting for a choice under way
    pub fn stop(&self) {
        let afh = &self.shared.afh;
        lock(&afh.state).end = true;
        afh.wake.notify_all();
        drop(lock(&self.thread).take());
    }
}

#[cfg(test)]
mod tests {
    use bt_config::afh::{MIN_OBSERVATIONS, SETTLE_READINGS};

    use super::*;

    const A: Addr = [1; 6];

    /// All but channel 0
    fn without_0() -> [u8; 10] {
        let mut map = ALL;
        map[0] = 0xFE;
        map
    }

    fn read(afh: &Afh, addr: Addr, times: usize) {
        (0..times).for_each(|_| afh.on_map(addr, &without_0()));
    }

    fn left_out(afh: &Afh) -> [Option<f32>; 2] {
        let s = lock(&afh.state);
        [s.history.left_out(0), s.history.left_out(1)]
    }

    #[test]
    fn the_maps_are_those_of_one_link() {
        let afh = Afh::default();
        read(&afh, A, MIN_OBSERVATIONS);
        assert_eq!(left_out(&afh), [Some(1.0), Some(0.0)]);
        // Other headphones
        read(&afh, [2; 6], 1);
        assert_eq!(left_out(&afh), [None, None]);
        read(&afh, [2; 6], MIN_OBSERVATIONS);
        assert_eq!(left_out(&afh), [Some(1.0), Some(0.0)]);
        afh.on_link_down();
        assert_eq!(left_out(&afh), [None, None]);
    }

    #[test]
    fn what_the_host_left_out_is_not_the_controllers_finding() {
        let afh = Afh::default();
        assert!(!afh.tells(None));
        // From here on it is this link's
        read(&afh, A, 1);
        assert!(afh.tells(Some(without_0())) && !afh.tells(Some(without_0())));
        // The controller takes a moment to go by it
        read(&afh, A, SETTLE_READINGS as usize);
        assert_eq!(lock(&afh.state).history.left_out(1), None);
        read(&afh, A, MIN_OBSERVATIONS);
        assert_eq!(left_out(&afh), [None, Some(0.0)]);
    }
}
