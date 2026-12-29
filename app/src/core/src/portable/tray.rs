//! The core's tray icon on Linux ([`linux_sys::tray`]), with the menu of the
//! other trays (tray_menu.rs). A click opens the window: there is no flyout.
//!
//! A thread of its own shows it, so the core never waits for the desktop.
//! Whether the desktop shows the icon goes to the window (Event::Tray),
//! whose settings about the tray depend on it. A desktop without a tray, or
//! no desktop at all, changes nothing else.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Weak};

use linux_sys::tray::{Action, Entry, Icon, Tray, View};
use session_host::shell::{ToCore, TrayItem, TrayModel, UiPage};

use crate::state::{CoreState, TrayView};
use crate::tray_menu::{TrayCore, first_view, tray_action, tray_model};

/// The app icon at the sizes a panel takes, scaled up to 200 %
/// (app/resources/make_icon.py)
const IMAGES: [&[u8]; 4] = [
    include_bytes!("../../../../../packaging/linux/icons/hicolor/16x16/apps/io.github.seiyafunaokajp.bluecaster.png"),
    include_bytes!("../../../../../packaging/linux/icons/hicolor/24x24/apps/io.github.seiyafunaokajp.bluecaster.png"),
    include_bytes!("../../../../../packaging/linux/icons/hicolor/32x32/apps/io.github.seiyafunaokajp.bluecaster.png"),
    include_bytes!("../../../../../packaging/linux/icons/hicolor/48x48/apps/io.github.seiyafunaokajp.bluecaster.png"),
];

enum Told {
    /// By the core: its state changed
    View(TrayView),
    /// By the user
    Act(Action),
    /// By the desktop: the icon shows, or not any more
    Visible(bool),
    /// By the core: it ends
    End,
}

/// The tray before and while the core runs: what it is told waits until
/// [`TrayThread::start`]
pub(crate) struct TrayThread {
    tell: Sender<Told>,
    told: Receiver<Told>,
}

/// Takes the icon away when the core ends
pub(crate) struct Running(Sender<Told>);

impl TrayThread {
    pub(crate) fn new() -> TrayThread {
        let (tell, told) = mpsc::channel();
        TrayThread { tell, told }
    }

    /// Shows the core's state from now on
    pub(crate) fn show(&self) -> impl Fn(TrayView) + Send + Sync + 'static {
        let tell = self.tell.clone();
        move |view| {
            let _ = tell.send(Told::View(view));
        }
    }

    pub(crate) fn start(self, state: &Arc<CoreState>) -> Running {
        let running = Running(self.tell.clone());
        let core = Core(Arc::downgrade(state));
        let run = move || self.run(&core);
        if let Err(e) = std::thread::Builder::new().name("tray".into()).spawn(run) {
            tracing::warn!("tray icon: cannot start the thread: {e}");
        }
        running
    }

    fn run(self, core: &Core) {
        // Without the window's program the menu has nothing to open
        let window = session_host::shell::has_ui();
        let mut view = first_view();
        let (act, see) = (self.tell.clone(), self.tell);
        let tray = Tray::new(
            "BlueCaster",
            icons(),
            shown(&tray_model(&view), window),
            move |a| {
                let _ = act.send(Told::Act(a));
            },
            move |v| {
                let _ = see.send(Told::Visible(v));
            },
        );
        let tray = match tray {
            Ok(tray) => tray,
            Err(why) => return tracing::info!("tray icon: none: {why}"),
        };
        while let Ok(told) = self.told.recv() {
            match told {
                Told::View(v) => {
                    tray.set(shown(&tray_model(&v), window));
                    view = v;
                }
                Told::Act(Action::Click) => tray_action(core, &view, ToCore::Click),
                Told::Act(Action::Chosen(id)) => tray_action(core, &view, ToCore::Menu { id }),
                Told::Visible(v) => {
                    tracing::info!("tray icon: {}", if v { "shown" } else { "the desktop shows none now" });
                    core.with(|s| s.publish(ipc::Event::Tray(v)));
                }
                Told::End => break,
            }
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.send(Told::End);
    }
}

/// The model as the desktop's tray takes it. `window`: there is a window to
/// open.
fn shown(model: &TrayModel, window: bool) -> View {
    let (title, text) = model.tooltip.split_once('\n').unwrap_or((&model.tooltip, ""));
    let mut menu: Vec<Entry> = model.items.iter().map(entry).collect();
    if !window {
        // With the line below it
        let open = menu.iter().position(|e| matches!(e, Entry::Item { id, .. } if id == "open"));
        if let Some(at) = open {
            menu.drain(at..(at + 2).min(menu.len()));
        }
    }
    View { title: title.to_owned(), text: text.to_owned(), menu }
}

fn entry(item: &TrayItem) -> Entry {
    match item {
        TrayItem::Separator => Entry::Separator,
        TrayItem::Item { id, label, enabled } => {
            Entry::Item { id: id.clone(), label: label.clone(), enabled: *enabled, checked: None }
        }
        TrayItem::Check { id, label, enabled, checked } => {
            Entry::Item { id: id.clone(), label: label.clone(), enabled: *enabled, checked: Some(*checked) }
        }
    }
}

fn icons() -> Vec<Icon> {
    let icons: Vec<Icon> = IMAGES.iter().filter_map(|png| icon(png)).collect();
    if icons.len() < IMAGES.len() {
        tracing::warn!("tray icon: {} of {} images read", icons.len(), IMAGES.len());
    }
    icons
}

/// An RGBA image of the package as the tray takes it; None for any other
fn icon(image: &[u8]) -> Option<Icon> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(image)).read_info().ok()?;
    let mut rgba = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut rgba).ok()?;
    if (info.color_type, info.bit_depth) != (png::ColorType::Rgba, png::BitDepth::Eight) {
        return None;
    }
    rgba.truncate(info.buffer_size());
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.rotate_right(1);
    }
    Some(Icon { width: info.width.try_into().ok()?, height: info.height.try_into().ok()?, argb: rgba })
}

struct Core(Weak<CoreState>);

impl Core {
    fn with(&self, f: impl FnOnce(&Arc<CoreState>)) {
        if let Some(s) = self.0.upgrade() {
            f(&s);
        }
    }
}

impl TrayCore for Core {
    fn start_profile(&self, name: &str) {
        self.with(|s| {
            if let Err(e) = s.start_profile(name) {
                tracing::warn!("tray: the profile did not start: {}", e.code);
            }
        });
    }

    fn stop(&self) {
        self.with(|s| s.stop());
    }

    fn set_noise_control(&self, mode: ipc::NoiseMode) {
        self.with(|s| {
            if !s.service.set_noise_control(mode) {
                tracing::info!("tray: the earbuds take no {mode:?} now");
            }
        });
    }

    fn quit(&self) {
        self.with(|s| s.quit());
    }

    fn launch_ui(&self, page: UiPage) {
        session_host::shell::launch_ui(page);
    }

    fn click_opens_flyout(&self) -> bool {
        false
    }

    fn flyout_with_quick_settings(&self) -> bool {
        false
    }

    /// There is no agent
    fn agent_ready(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(view: &View) -> Vec<&str> {
        let mut ids = Vec::new();
        for e in &view.menu {
            ids.push(if let Entry::Item { id, .. } = e { id.as_str() } else { "-" });
        }
        ids
    }

    #[test]
    fn the_menu_is_the_other_trays() {
        let v = TrayView {
            streaming: true,
            tooltip: "BlueCaster - Connected (Buds)\nLDAC\nBattery 80%".into(),
            profiles: vec!["p1".into(), "p2".into()],
            labels: vec!["Buds".into(), "WH".into()],
            active_profile: Some("p1".into()),
            ..first_view()
        };
        let view = shown(&tray_model(&v), true);
        assert_eq!((view.title.as_str(), view.text.as_str()), ("BlueCaster - Connected (Buds)", "LDAC\nBattery 80%"));
        assert_eq!(ids(&view), ["open", "-", "profile:0", "profile:1", "-", "disconnect", "-", "exit"]);
        let device = |id: &str, label: &str, checked| Entry::Item {
            id: id.into(),
            label: label.into(),
            enabled: true,
            checked: Some(checked),
        };
        assert_eq!(view.menu[2..4], [device("profile:0", "Buds", true), device("profile:1", "WH", false)]);
        let quit = Entry::Item { id: "exit".into(), label: "Quit BlueCaster".into(), enabled: true, checked: None };
        assert_eq!(view.menu.last(), Some(&quit));
    }

    /// The package has the core alone
    #[test]
    fn nothing_opens_a_window_that_is_not_there() {
        assert_eq!(ids(&shown(&tray_model(&first_view()), false)), ["disconnect", "-", "exit"]);
    }

    #[test]
    fn the_images_are_read() {
        let icons = icons();
        assert_eq!(
            icons.iter().map(|i| (i.width, i.height)).collect::<Vec<_>>(),
            [(16, 16), (24, 24), (32, 32), (48, 48)]
        );
        for i in icons {
            assert_eq!(i.argb.len(), (i.width * i.height * 4) as usize);
            // The corner is outside the tile, the middle inside it
            assert_eq!(i.argb[0], 0, "clear");
            assert_eq!(i.argb[i.argb.len() / 2 + 2 * i.width as usize], 255, "opaque");
        }
        assert_eq!(icon(b"no image"), None);
    }
}
