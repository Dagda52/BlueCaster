//! The channels Bluetooth leaves to Wi-Fi. Which ones is for the caller to
//! choose, who knows the PC's Wi-Fi; this asks on a thread of its own, as
//! the answer may take a while, and hands changes to the controller. The
//! caller is shown what the controller itself makes of the channels: its
//! maps of the stream's link, read every 5 s (bt-engine's details.rs).
//!
//! A stream that takes most of the radio time ([`bt_api::BusyStart`]) also
//! needs what bt-host does for it on Realtek controllers: its first start
//! waits until the link hops over the channels chosen (stream.rs), the
//! controller then keeps them ([`MapHold`]), and page scan is off while it
//! plays (bt-engine).

use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use bt_config::afh::{ControllerHistory, in_force};
use bt_config::map_hold::MapHold;
use bt_stack::Stack;

use crate::state::{Addr, Shared, lock};

/// The Wi-Fi in use changes without a word: asked again this often
const EVERY: Duration = Duration::from_secs(30);
/// Between the controller's own assessment coming on again and new channels
/// for it: time to take that in
const ASSESSMENT_FIRST: Duration = Duration::from_millis(2500);
/// Write AFH Channel Assessment Mode
pub const WRITE_ASSESSMENT_MODE: u16 = 0x0C49;
/// Its company ID: other makers' controllers were not tried
pub const REALTEK: u16 = 0x005D;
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
    /// When the channels are chosen next
    due: Instant,
    /// The controller was told what the policy now makes of the channels
    settled: bool,
    hold: MapHold,
    /// The stream wants its channels held
    wants_hold: bool,
    /// The next stream's link has to come by its channels anew
    release: bool,
    /// Something [`MapHold`] goes by changed
    look: bool,
}

/// What the thread does next
enum Next {
    /// The policy, and the maps so far
    Choose(String, ControllerHistory),
    /// [`Afh::assessment`]
    Look,
    End,
}

/// What came of a choice
#[derive(Debug, PartialEq, Eq)]
enum Told {
    Nothing,
    /// The controller is to assess the channels itself first
    Later,
    Map,
}

/// The controller's own assessment is to go on or off; the channels of the
/// map last read
#[derive(Debug, PartialEq, Eq)]
struct Assessment {
    on: bool,
    channels: Option<usize>,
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
            due: Instant::now(),
            settled: false,
            hold: MapHold::default(),
            wants_hold: false,
            release: false,
            look: false,
        };
        Afh { state: Mutex::new(state), wake: Condvar::new() }
    }
}

impl Afh {
    /// The controller's map of the stream's link to `addr`; None: adaptive
    /// hopping is off, which says nothing about the channels. True: the link
    /// hops over them as asked for.
    pub fn on_map(&self, addr: Addr, map: Option<&[u8; 10]>) -> bool {
        let mut s = lock(&self.state);
        let s = &mut *s;
        if s.link != Some(addr) {
            s.history.clear();
            s.link = Some(addr);
        }
        s.hold.read(map.copied());
        // At once: some firmware cuts the map down within seconds
        s.look = true;
        self.wake.notify_all();
        let Some(map) = map else { return false };
        s.history.record(map, s.sent.as_ref());
        s.settled && !s.changed && in_force(map, s.sent.as_ref())
    }

    /// The stream is about to start, for the first time as it is set up now
    pub fn on_first_start(&self, wants_hold: bool) {
        let mut s = lock(&self.state);
        s.wants_hold = wants_hold;
        s.release = true;
        s.look = true;
        self.wake.notify_all();
    }

    /// The stream or its connection is over
    pub fn on_stream_over(&self) {
        let mut s = lock(&self.state);
        s.wants_hold = false;
        s.look = true;
        self.wake.notify_all();
    }

    /// The stream's link is down: the next one may go through other air
    pub fn on_link_down(&self) {
        let mut s = lock(&self.state);
        s.history.clear();
        s.link = None;
        s.hold.read(None);
        s.release = true;
        s.look = true;
        self.wake.notify_all();
    }

    /// The controller did not take [`WRITE_ASSESSMENT_MODE`]
    pub fn on_assessment_refused(&self, status: Option<u8>) {
        tracing::warn!("AFH: channel assessment mode refused ({status:02X?})");
        lock(&self.state).hold.refused();
    }

    /// Waits until there is something to do
    fn next(&self) -> Next {
        let mut s = lock(&self.state);
        loop {
            let left = s.due.saturating_duration_since(Instant::now());
            if s.end {
                return Next::End;
            }
            if s.changed || left.is_zero() {
                s.changed = false;
                s.due = Instant::now() + EVERY;
                return Next::Choose(s.policy.clone(), s.history.clone());
            }
            if std::mem::take(&mut s.look) {
                return Next::Look;
            }
            s = self.wake.wait_timeout(s, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// Notes what the controller is to be told
    fn tells(&self, map: Option<[u8; 10]>) -> Told {
        let mut s = lock(&self.state);
        if s.sent == map {
            s.settled = true;
            return Told::Nothing;
        }
        if s.hold.is_off() {
            (s.settled, s.release, s.look) = (false, true, true);
            s.due = Instant::now() + ASSESSMENT_FIRST;
            return Told::Later;
        }
        s.sent = map;
        s.settled = true;
        s.history.host_changed();
        s.hold.read(None);
        Told::Map
    }

    /// Whether the controller's own assessment is to change now.
    /// `can_hold`: there is a connection to hold the channels of, on a
    /// controller that needs it.
    fn assessment(&self, can_hold: bool) -> Option<Assessment> {
        let mut s = lock(&self.state);
        let s = &mut *s;
        let release = std::mem::take(&mut s.release) && s.hold.is_off();
        let on = if release {
            true
        } else if s.settled {
            s.hold.step(can_hold && s.wants_hold, s.sent.as_ref())?
        } else {
            return None;
        };
        let channels = s.hold.channels();
        s.hold.sent(on);
        Some(Assessment { on, channels })
    }
}

/// Hands on what was chosen, if it is new to the controller
fn tell(stack: &Stack, shared: &Shared, choice: Option<&ChannelChoice>) {
    shared.stats.with_radio(|r| {
        r.afh_usable = choice.map(|c| c.usable);
        r.afh_avoided = choice.map(|c| c.avoided.clone()).unwrap_or_default();
    });
    let map = choice.map(|c| c.map);
    if shared.afh.tells(map) == Told::Map {
        stack.set_afh_channels(map.unwrap_or(ALL));
        tracing::info!(
            "AFH host classification: {}",
            match choice {
                Some(c) => format!("avoid Wi-Fi {} ({} of 79 channels usable)", c.avoided, c.usable),
                None => "cleared".into(),
            }
        );
    }
}

/// The controller's own channel assessment on or off
fn assess(stack: &Stack, a: &Assessment) {
    stack.send_command(WRITE_ASSESSMENT_MODE, vec![u8::from(a.on)]);
    let channels = a.channels;
    if a.on {
        tracing::info!("AFH: the adapter assesses the channels itself again (last map: {channels:?} channels)");
    } else {
        tracing::info!("AFH: channel assessment of the adapter off, keeping {} channels", channels.unwrap_or_default());
    }
}

pub struct Worker {
    shared: Arc<Shared>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Worker {
    pub fn start(mut chooser: Box<dyn ChannelChooser>, stack: Arc<Stack>, shared: Arc<Shared>) -> Worker {
        let ours = shared.clone();
        let realtek = stack.controller().manufacturer == REALTEK;
        let run = move || {
            loop {
                match shared.afh.next() {
                    Next::End => return,
                    Next::Choose(policy, history) => {
                        let choice = chooser.choose(&policy, &history);
                        tell(&stack, &shared, choice.as_ref());
                    }
                    Next::Look => {}
                }
                let connected = shared.update(|s| s.connected);
                if let Some(a) = shared.afh.assessment(realtek && connected) {
                    assess(&stack, &a);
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
        for _ in 0..times {
            afh.on_map(addr, Some(&without_0()));
        }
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
        assert_eq!(afh.tells(None), Told::Nothing);
        // From here on it is this link's
        read(&afh, A, 1);
        assert_eq!(afh.tells(Some(without_0())), Told::Map);
        assert_eq!(afh.tells(Some(without_0())), Told::Nothing);
        // The controller takes a moment to go by it
        read(&afh, A, SETTLE_READINGS as usize);
        assert_eq!(lock(&afh.state).history.left_out(1), None);
        read(&afh, A, MIN_OBSERVATIONS);
        assert_eq!(left_out(&afh), [None, Some(0.0)]);
    }

    #[test]
    fn the_channels_of_a_busy_stream_are_held() {
        let afh = Afh::default();
        let on = |channels| Some(Assessment { on: true, channels });
        let off = Some(Assessment { on: false, channels: Some(78) });
        // Not before the channels are chosen, and over them
        assert!(!afh.on_map(A, Some(&without_0())));
        lock(&afh.state).changed = false;
        assert_eq!(afh.tells(Some(without_0())), Told::Map);
        afh.on_first_start(true);
        assert!(!afh.on_map(A, Some(&ALL)) && !afh.on_map(A, None));
        assert_eq!(afh.assessment(true), None);
        assert!(afh.on_map(A, Some(&without_0())));
        // Not on another maker's controller
        assert_eq!(afh.assessment(false), None);
        assert_eq!((afh.assessment(true), afh.assessment(true)), (off, None));

        // New channels wait until the controller assesses them again
        assert_eq!(afh.tells(None), Told::Later);
        assert_eq!(afh.assessment(true), on(Some(78)));
        assert!(!afh.on_map(A, Some(&without_0())));
        assert_eq!((afh.assessment(true), afh.tells(None)), (None, Told::Map));
        // Nothing is left out: nothing to hold
        assert!(afh.on_map(A, Some(&ALL)));
        assert_eq!(afh.assessment(true), None);
        assert_eq!(afh.tells(Some(without_0())), Told::Map);

        // The end of the stream, of its link, and its next setup
        for ends in [Afh::on_stream_over as fn(&Afh), Afh::on_link_down, |afh| afh.on_first_start(true)] {
            afh.on_first_start(true);
            assert_eq!(afh.assessment(true), None);
            assert!(afh.on_map(A, Some(&without_0())));
            assert_eq!(afh.assessment(true).map(|a| a.on), Some(false));
            ends(&afh);
            assert_eq!(afh.assessment(true).map(|a| a.on), Some(true));
            assert_eq!(afh.assessment(true), None);
        }
    }

    #[test]
    fn an_assessment_mode_that_is_refused_is_left_alone() {
        let afh = Afh::default();
        lock(&afh.state).changed = false;
        assert_eq!(afh.tells(Some(without_0())), Told::Map);
        afh.on_first_start(true);
        afh.on_map(A, Some(&without_0()));
        assert_eq!(afh.assessment(true).map(|a| a.on), Some(false));
        afh.on_assessment_refused(Some(1));
        afh.on_map(A, Some(&without_0()));
        assert_eq!(afh.assessment(true), None);
    }
}
