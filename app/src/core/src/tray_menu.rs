//! What the core's tray shows and does, for the trays of other processes:
//! the session agent's on Windows (headless.rs) and the desktop's on Linux
//! (portable/tray.rs). The resident mode's own tray (resident.rs) builds its
//! menu itself, from the same parts.

use session_host::shell::{ToCore, TrayItem, TrayModel, UiPage};

use crate::state::TrayView;

/// Profiles listed in the tray menu (as v1)
pub(crate) const TRAY_PROFILES: usize = 10;

/// The tray before the core's first view (the resident mode's)
pub(crate) fn first_view() -> TrayView {
    TrayView {
        streaming: false,
        tooltip: "BlueCaster".into(),
        profiles: Vec::new(),
        labels: Vec::new(),
        active_profile: None,
        language: "en".into(),
        noise_modes: Vec::new(),
        noise: None,
        battery: None,
    }
}

fn tr(lang: &str, key: &str, default: &str) -> String {
    bluecaster_core::messages::translate(lang, key, default)
}

/// The tray menu's noise control (AirPods, #595): a heading that cannot be
/// chosen, then each listening mode
pub(crate) struct NoiseMenu {
    pub title: String,
    pub modes: Vec<NoiseItem>,
}

/// A listening mode in the tray menu: "noise:<i>" of `TrayView::noise_modes`,
/// checked when in force
pub(crate) struct NoiseItem {
    pub id: String,
    pub label: String,
    pub checked: bool,
}

/// None when the earbuds offer no listening modes
pub(crate) fn noise_menu(view: &TrayView) -> Option<NoiseMenu> {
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
pub(crate) fn noise_mode_of(view: &TrayView, id: &str) -> Option<ipc::NoiseMode> {
    let i = id.strip_prefix("noise:")?.parse::<usize>().ok()?;
    view.noise_modes.get(i).copied()
}

/// The tray's menu, as the resident mode builds it (resident.rs
/// `build_menu`): open, the profiles by their device, disconnect, exit
pub(crate) fn tray_model(view: &TrayView) -> TrayModel {
    let lang = view.language.as_str();
    let item = |id: &str, label: String, enabled: bool| TrayItem::Item { id: id.into(), label, enabled };
    let mut items = vec![item("open", tr(lang, "tray.open", "Open BlueCaster"), true), TrayItem::Separator];
    for (i, (name, label)) in view.profiles.iter().zip(&view.labels).take(TRAY_PROFILES).enumerate() {
        let checked = view.streaming && view.active_profile.as_deref() == Some(name.as_str());
        items.push(TrayItem::Check { id: format!("profile:{i}"), label: label.clone(), enabled: true, checked });
    }
    if !view.profiles.is_empty() {
        items.push(TrayItem::Separator);
    }
    if let Some(noise) = noise_menu(view) {
        items.push(item("noise", noise.title, false));
        for m in noise.modes {
            items.push(TrayItem::Check { id: m.id, label: m.label, enabled: true, checked: m.checked });
        }
        items.push(TrayItem::Separator);
    }
    items.push(item("disconnect", tr(lang, "tray.disconnect", "Disconnect"), view.streaming));
    items.push(TrayItem::Separator);
    // As the other programs of the system call it
    let exit =
        if cfg!(windows) { tr(lang, "tray.exit", "Exit") } else { tr(lang, "ui.settings.quit", "Quit BlueCaster") };
    items.push(item("exit", exit, true));
    TrayModel { tooltip: view.tooltip.clone(), items, battery: view.battery }
}

/// What the tray's actions do in the core
pub(crate) trait TrayCore {
    fn start_profile(&self, name: &str);
    fn stop(&self);
    /// The streaming earbuds' listening mode (AirPods)
    fn set_noise_control(&self, mode: ipc::NoiseMode);
    fn quit(&self);
    fn launch_ui(&self, page: UiPage);
    /// A click on the icon opens the flyout, not the main window
    fn click_opens_flyout(&self) -> bool;
    /// The flyout opens above Quick Settings
    fn flyout_with_quick_settings(&self) -> bool;
    /// A new agent: the tray as it is now, the Run values looked at
    fn agent_ready(&self);
}

/// An action of the agent's tray, as the resident mode's tray does it
/// (`view`: the tray's last view, whose profiles the menu lists)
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
            "disconnect" => core.stop(),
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
            language: "en".into(),
            noise_modes: Vec::new(),
            noise: None,
            battery: None,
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
    fn the_model_is_the_resident_menu() {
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
        // At most TRAY_PROFILES profiles
        let many = TrayView {
            profiles: (0..15).map(|i| format!("p{i}")).collect(),
            labels: (0..15).map(|i| format!("d{i}")).collect(),
            ..view(false)
        };
        assert_eq!(tray_model(&many).item_ids().filter(|i| i.starts_with("profile:")).count(), 10);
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
    fn actions_do_what_the_resident_tray_does() {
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
