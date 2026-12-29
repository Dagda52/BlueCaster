//! The tray's menu and what its items do, for both trays: the resident
//! core's own (resident.rs) and the session agent's (agent_shell.rs), which
//! shows the model a headless core sends (headless.rs).
//!
//! [`tray_model`] makes the menu from the core's view of the state,
//! [`build_menu`] the native menu from that, and [`tray_action`] does what the
//! user chose.

use std::sync::Arc;

use session_host::shell::{ToCore, TrayItem, TrayModel, UiPage};
use tray_icon::menu::{CheckMenuItem, IsMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};

use crate::adapter_switch::Owner;
use crate::state::{CoreState, TrayView};

/// Devices listed in the menu itself (as v1); the others are in a submenu
const TRAY_PROFILES: usize = 10;

/// The tray before the core's first view
pub(crate) fn first_view() -> TrayView {
    TrayView { tooltip: "BlueCaster".into(), language: "en".into(), ..TrayView::default() }
}

fn tr(lang: &str, key: &str, default: &str) -> String {
    bluecaster_core::messages::translate(lang, key, default)
}

/// The tray menu's noise control (AirPods, #595): a heading that cannot be
/// chosen, then each listening mode
struct NoiseMenu {
    pub title: String,
    pub modes: Vec<NoiseItem>,
}

/// A listening mode in the tray menu: "noise:<i>" of `TrayView::noise_modes`,
/// checked when in force
struct NoiseItem {
    pub id: String,
    pub label: String,
    pub checked: bool,
}

/// None when the earbuds offer no listening modes
fn noise_menu(view: &TrayView) -> Option<NoiseMenu> {
    if view.noise_modes.is_empty() {
        return None;
    }
    let lang = view.language.as_str();
    let modes = view.noise_modes.iter().enumerate().map(|(i, &m)| {
        let (key, default) = match m {
            ipc::NoiseMode::Off => ("ui.home.noise_off", "Off"),
            ipc::NoiseMode::NoiseCancellation => ("ui.home.noise_cancellation", "Noise cancellation"),
            ipc::NoiseMode::Transparency => ("ui.home.noise_transparency", "Transparency"),
            ipc::NoiseMode::Adaptive => ("ui.home.noise_adaptive", "Adaptive"),
        };
        NoiseItem { id: format!("noise:{i}"), label: tr(lang, key, default), checked: view.noise == Some(m) }
    });
    Some(NoiseMenu { title: tr(lang, "ui.home.noise_control", "Noise control"), modes: modes.collect() })
}

/// The listening mode a "noise:<i>" menu item stands for
fn noise_mode_of(view: &TrayView, id: &str) -> Option<ipc::NoiseMode> {
    let i = id.strip_prefix("noise:")?.parse::<usize>().ok()?;
    view.noise_modes.get(i).copied()
}

/// The tray's menu: open, the devices, the earbuds' noise control, what the
/// stream offers, the adapter's hand-over, exit
pub(crate) fn tray_model(view: &TrayView) -> TrayModel {
    let lang = view.language.as_str();
    let item = |id: &str, label: String, enabled: bool| TrayItem::Item { id: id.into(), label, enabled };
    let mut items = vec![item("open", tr(lang, "tray.open", "Open BlueCaster"), true), TrayItem::Separator];
    // Each by its device (issue #86: profile names are not shown)
    let mut devices: Vec<TrayItem> = view
        .profiles
        .iter()
        .zip(&view.labels)
        .enumerate()
        .map(|(i, (name, label))| {
            let checked = view.streaming && view.active_profile.as_deref() == Some(name.as_str());
            TrayItem::Check { id: format!("profile:{i}"), label: label.clone(), enabled: true, checked }
        })
        .collect();
    let more = devices.split_off(devices.len().min(TRAY_PROFILES));
    if !devices.is_empty() {
        items.append(&mut devices);
        if !more.is_empty() {
            items.push(TrayItem::Submenu { label: tr(lang, "tray.more_devices", "More devices"), items: more });
        }
        items.push(TrayItem::Separator);
    }
    if let Some(noise) = noise_menu(view) {
        items.push(item("noise", noise.title, false));
        for m in noise.modes {
            items.push(TrayItem::Check { id: m.id, label: m.label, enabled: true, checked: m.checked });
        }
        items.push(TrayItem::Separator);
    }
    if let Some(checked) = view.mic_muted {
        let label = tr(lang, "tray.mute_mic", "Mute microphone");
        items.push(TrayItem::Check { id: "mic".into(), label, enabled: true, checked });
    }
    if view.resync {
        items.push(item("resync", tr(lang, "ui.settings.resync_key", "Reset audio delay"), true));
    }
    items.push(item("disconnect", tr(lang, "tray.disconnect", "Disconnect"), view.streaming));
    items.push(TrayItem::Separator);
    if let Some(to) = view.adapter {
        let (id, label) = match to {
            Owner::Windows => {
                ("adapter:windows", tr(lang, "ui.adapter.restore_title", "Return the adapter to Windows"))
            }
            Owner::BlueCaster => {
                ("adapter:connect", tr(lang, "tray.adapter_connect", "Switch the adapter to BlueCaster and connect"))
            }
        };
        items.push(item(id, label, !view.adapter_busy));
        items.push(TrayItem::Separator);
    }
    items.push(item("exit", tr(lang, "tray.exit", "Exit"), true));
    TrayModel { tooltip: view.tooltip.clone(), items, battery: view.battery }
}

/// The native menu of `model`
pub(crate) fn build_menu(model: &TrayModel) -> Menu {
    let menu = Menu::new();
    for item in &model.items {
        let _ = menu.append(native(item).as_ref());
    }
    menu
}

fn native(item: &TrayItem) -> Box<dyn IsMenuItem> {
    match item {
        TrayItem::Item { id, label, enabled } => Box::new(MenuItem::with_id(id.as_str(), label, *enabled, None)),
        TrayItem::Check { id, label, enabled, checked } => {
            Box::new(CheckMenuItem::with_id(id.as_str(), label, *enabled, *checked, None))
        }
        TrayItem::Submenu { label, items } => {
            let submenu = Submenu::new(label, true);
            for i in items {
                let _ = submenu.append(native(i).as_ref());
            }
            Box::new(submenu)
        }
        TrayItem::Separator => Box::new(PredefinedMenuItem::separator()),
    }
}

/// What the tray's actions do in the core. Each tray says what differs;
/// the rest is the core's own.
pub(crate) trait TrayCore {
    /// None: the core ends
    fn state(&self) -> Option<Arc<CoreState>>;
    fn quit(&self);
    fn launch_ui(&self, page: UiPage);
    /// A new agent: the tray as it is now, the Run values looked at
    fn agent_ready(&self);

    fn start_profile(&self, name: &str) {
        if let Some(s) = self.state() {
            s.connect_unseen(name, "tray");
        }
    }

    fn stop(&self) {
        if let Some(s) = self.state() {
            s.stop();
        }
    }

    /// The streaming earbuds' listening mode (AirPods)
    fn set_noise_control(&self, mode: ipc::NoiseMode) {
        if let Some(s) = self.state()
            && !s.service.set_noise_control(mode)
        {
            tracing::info!("tray: the earbuds take no {mode:?} now");
        }
    }

    /// The headset microphone muted or not, as Home's button
    fn mute_mic(&self, muted: bool) {
        if let Some(s) = self.state() {
            s.mute_mic(Some(muted), "tray");
        }
    }

    fn resync(&self) {
        if let Some(s) = self.state() {
            s.resync("tray");
        }
    }

    /// The adapter to Windows or to BlueCaster; returns at once
    fn switch_adapter(&self, to: Owner) {
        if let Some(s) = self.state() {
            s.switch_adapter(to, "tray");
        }
    }

    /// A click on the icon opens the flyout, not the main window
    fn click_opens_flyout(&self) -> bool {
        self.state().is_some_and(|s| s.tray_click_opens_flyout())
    }

    /// The flyout opens above Quick Settings
    fn flyout_with_quick_settings(&self) -> bool {
        self.state().is_some_and(|s| s.flyout_with_quick_settings())
    }
}

/// Does what the user did with the tray (`view`: the tray's last view, whose
/// devices the menu lists)
pub(crate) fn tray_action(core: &dyn TrayCore, view: &TrayView, action: ToCore) {
    match action {
        ToCore::Ready => core.agent_ready(),
        ToCore::Click => core.launch_ui(if core.click_opens_flyout() { UiPage::Flyout } else { UiPage::Main }),
        ToCore::QuickSettingsOpened => {
            if core.flyout_with_quick_settings() {
                core.launch_ui(UiPage::QuickSettings);
            }
        }
        ToCore::Menu { id } => match id.as_str() {
            "open" => core.launch_ui(UiPage::Main),
            // As the menu showed it: a second click before the menu follows
            // asks for the same again
            "mic" => match view.mic_muted {
                Some(muted) => core.mute_mic(!muted),
                None => tracing::debug!("tray: the microphone of an older menu"),
            },
            "resync" => core.resync(),
            "disconnect" => core.stop(),
            "adapter:windows" => core.switch_adapter(Owner::Windows),
            "adapter:connect" => core.switch_adapter(Owner::BlueCaster),
            "exit" => core.quit(),
            other if other.starts_with("noise:") => match noise_mode_of(view, other) {
                Some(mode) => core.set_noise_control(mode),
                None => tracing::debug!("tray: listening mode of an older menu"),
            },
            other => match other.strip_prefix("profile:").and_then(|i| i.parse::<usize>().ok()) {
                Some(i) => match view.profiles.get(i) {
                    Some(name) => core.start_profile(name),
                    None => tracing::debug!("tray: profile {i} of an older menu"),
                },
                None => tracing::debug!("tray: unknown menu item"),
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn view(streaming: bool) -> TrayView {
        TrayView {
            streaming,
            tooltip: "BlueCaster\nSony WH".into(),
            profiles: vec!["p1".into(), "p2".into()],
            labels: vec!["Sony WH".into(), "Buds".into()],
            active_profile: Some("p2".into()),
            ..first_view()
        }
    }

    /// AirPods: their listening modes between the profiles and Disconnect,
    /// under a heading, the one in force checked; a click asks for one
    #[test]
    fn noise_control_in_the_menu() {
        use ipc::NoiseMode::*;
        let v = TrayView {
            noise_modes: vec![Off, NoiseCancellation, Transparency],
            noise: Some(Transparency),
            ..view(true)
        };
        let m = tray_model(&v);
        assert_eq!(
            m.item_ids().collect::<Vec<_>>(),
            ["open", "profile:0", "profile:1", "noise", "noise:0", "noise:1", "noise:2", "disconnect", "exit"]
        );
        assert!(m.items.contains(&TrayItem::Item {
            id: "noise".into(),
            label: "Noise control".into(),
            enabled: false
        }));
        let checked: Vec<&str> = m
            .items
            .iter()
            .filter_map(|i| match i {
                TrayItem::Check { id, checked: true, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(checked, ["profile:1", "noise:2"]);
        assert!(m.items.contains(&TrayItem::Check {
            id: "noise:1".into(),
            label: "Noise cancellation".into(),
            enabled: true,
            checked: false
        }));
        let fake = Fake::default();
        for id in ["noise:1", "noise:9", "noise:x", "noise"] {
            tray_action(&fake, &v, ToCore::Menu { id: id.into() });
        }
        assert_eq!(*fake.did.borrow(), ["noise NoiseCancellation"]);
    }

    #[test]
    fn the_menu_lists_what_there_is() {
        let m = tray_model(&view(true));
        assert_eq!(m.tooltip, "BlueCaster\nSony WH");
        assert_eq!(m.item_ids().collect::<Vec<_>>(), ["open", "profile:0", "profile:1", "disconnect", "exit"]);
        let checked: Vec<bool> = m
            .items
            .iter()
            .filter_map(|i| if let TrayItem::Check { checked, .. } = i { Some(*checked) } else { None })
            .collect();
        assert_eq!(checked, [false, true]);
        assert!(m.items.contains(&TrayItem::Item {
            id: "disconnect".into(),
            label: "Disconnect".into(),
            enabled: true
        }));
        // Not streaming: nothing checked, nothing to disconnect
        let idle = tray_model(&view(false));
        assert!(idle.items.iter().all(|i| !matches!(i, TrayItem::Check { checked: true, .. })));
        assert!(idle.items.contains(&TrayItem::Item {
            id: "disconnect".into(),
            label: "Disconnect".into(),
            enabled: false
        }));
        // No profiles: one separator fewer
        let first = tray_model(&first_view());
        assert_eq!(first.item_ids().collect::<Vec<_>>(), ["open", "disconnect", "exit"]);
        assert_eq!(first.items.len(), 5);
    }

    /// The devices after the first ten are one level down, and connect too
    #[test]
    fn more_than_ten_devices_go_into_a_submenu() {
        let many = |n: usize| TrayView {
            profiles: (0..n).map(|i| format!("p{i}")).collect(),
            labels: (0..n).map(|i| format!("d{i}")).collect(),
            active_profile: Some("p11".into()),
            ..view(true)
        };
        let submenu = |v: &TrayView| {
            tray_model(v).items.into_iter().find_map(|i| match i {
                TrayItem::Submenu { label, items } => Some((label, items)),
                _ => None,
            })
        };
        assert_eq!(submenu(&many(10)), None);
        let v = many(12);
        let (label, items) = submenu(&v).unwrap();
        assert_eq!(label, "More devices");
        let check = |i: usize, checked| TrayItem::Check {
            id: format!("profile:{i}"),
            label: format!("d{i}"),
            enabled: true,
            checked,
        };
        assert_eq!(items, [check(10, false), check(11, true)]);
        assert_eq!(tray_model(&v).item_ids().filter(|i| i.starts_with("profile:")).count(), 12);
        let fake = Fake::default();
        tray_action(&fake, &v, ToCore::Menu { id: "profile:11".into() });
        assert_eq!(*fake.did.borrow(), ["start p11"]);
    }

    #[test]
    fn the_stream_adds_its_own_items() {
        let v = TrayView { mic_muted: Some(true), resync: true, ..view(true) };
        let m = tray_model(&v);
        let ids: Vec<&str> = m.item_ids().collect();
        assert_eq!(ids, ["open", "profile:0", "profile:1", "mic", "resync", "disconnect", "exit"]);
        let label = "Mute microphone".to_string();
        assert!(m.items.contains(&TrayItem::Check { id: "mic".into(), label, enabled: true, checked: true }));
        let fake = Fake::default();
        tray_action(&fake, &v, ToCore::Menu { id: "mic".into() });
        tray_action(&fake, &TrayView { mic_muted: Some(false), ..v }, ToCore::Menu { id: "mic".into() });
        tray_action(&fake, &view(true), ToCore::Menu { id: "mic".into() });
        tray_action(&fake, &view(true), ToCore::Menu { id: "resync".into() });
        assert_eq!(*fake.did.borrow(), ["mute false", "mute true", "resync"]);
    }

    /// One entry for the adapter, the way it can go now
    #[test]
    fn the_adapter_goes_to_the_other_owner() {
        let entry = |v: &TrayView| {
            tray_model(v).items.into_iter().find_map(|i| match i {
                TrayItem::Item { id, label, enabled } if id.starts_with("adapter:") => Some((id, label, enabled)),
                _ => None,
            })
        };
        assert_eq!(entry(&view(false)), None);
        let v = TrayView { adapter: Some(Owner::Windows), ..view(true) };
        assert_eq!(entry(&v), Some(("adapter:windows".into(), "Return the adapter to Windows".into(), true)));
        let v = TrayView { adapter: Some(Owner::BlueCaster), adapter_busy: true, ..view(false) };
        let (id, label, enabled) = entry(&v).unwrap();
        assert_eq!((id.as_str(), enabled), ("adapter:connect", false));
        assert_eq!(label, "Switch the adapter to BlueCaster and connect");
        let fake = Fake::default();
        for id in ["adapter:windows", "adapter:connect"] {
            tray_action(&fake, &v, ToCore::Menu { id: id.into() });
        }
        assert_eq!(*fake.did.borrow(), ["adapter Windows", "adapter BlueCaster"]);
    }

    /// The streaming device's battery goes to the agent, which draws it as
    /// the icon (#807)
    #[test]
    fn the_battery_level_goes_to_the_agent() {
        assert_eq!(tray_model(&view(true)).battery, None);
        let v = TrayView { battery: Some(55), ..view(true) };
        assert_eq!(tray_model(&v).battery, Some(55));
    }

    #[derive(Default)]
    struct Fake {
        flyout: bool,
        quick_settings: bool,
        did: RefCell<Vec<String>>,
    }

    impl TrayCore for Fake {
        fn state(&self) -> Option<Arc<CoreState>> {
            None
        }
        fn mute_mic(&self, muted: bool) {
            self.did.borrow_mut().push(format!("mute {muted}"));
        }
        fn resync(&self) {
            self.did.borrow_mut().push("resync".into());
        }
        fn switch_adapter(&self, to: Owner) {
            self.did.borrow_mut().push(format!("adapter {to:?}"));
        }
        fn start_profile(&self, name: &str) {
            self.did.borrow_mut().push(format!("start {name}"));
        }
        fn stop(&self) {
            self.did.borrow_mut().push("stop".into());
        }
        fn set_noise_control(&self, mode: ipc::NoiseMode) {
            self.did.borrow_mut().push(format!("noise {mode:?}"));
        }
        fn quit(&self) {
            self.did.borrow_mut().push("quit".into());
        }
        fn launch_ui(&self, page: UiPage) {
            self.did.borrow_mut().push(format!("ui {page:?}"));
        }
        fn click_opens_flyout(&self) -> bool {
            self.flyout
        }
        fn flyout_with_quick_settings(&self) -> bool {
            self.quick_settings
        }
        fn agent_ready(&self) {
            self.did.borrow_mut().push("ready".into());
        }
    }

    #[test]
    fn an_item_does_what_it_says() {
        let v = view(true);
        let menu = |id: &str| ToCore::Menu { id: id.into() };
        let fake = Fake::default();
        for a in [
            ToCore::Ready,
            menu("open"),
            menu("profile:1"),
            menu("profile:7"),
            menu("profile:x"),
            menu("nonsense"),
            menu("disconnect"),
            ToCore::Click,
            ToCore::QuickSettingsOpened,
            menu("exit"),
        ] {
            tray_action(&fake, &v, a);
        }
        assert_eq!(*fake.did.borrow(), ["ready", "ui Main", "start p2", "stop", "ui Main", "quit"]);
        // Settings: the click opens the flyout, or the flyout opens with
        // Quick Settings (then the click opens the window)
        let flyout = Fake { flyout: true, ..Fake::default() };
        tray_action(&flyout, &v, ToCore::Click);
        let qs = Fake { quick_settings: true, ..Fake::default() };
        tray_action(&qs, &v, ToCore::QuickSettingsOpened);
        assert_eq!(*flyout.did.borrow(), ["ui Flyout"]);
        assert_eq!(*qs.did.borrow(), ["ui QuickSettings"]);
    }
}
