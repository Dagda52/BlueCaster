//! A real Bluetooth adapter on USB as a [`Transport`] for the emulated
//! devices, with its firmware loaded.
//!
//! - `usb.rs`: the adapter and its pipes
//! - `firmware.rs`: which of BlueCaster's loaders (bt-chips) an adapter needs,
//!   and where the files are
//! - `bring_up.rs`: runs that loader, also when the adapter leaves USB on the
//!   way and comes back. Knows no USB: the tests put a scripted adapter there

#![forbid(unsafe_code)]

mod bring_up;
mod firmware;
#[cfg(test)]
mod tests;
mod usb;

use std::path::Path;

use bluecaster_emu_host::transport::Transport;

pub use firmware::default_folder;
pub use usb::Choice;

/// Opens the adapter, also from the system's driver on Linux, which gets it
/// back at the end. If its chip needs firmware and has none yet, that is
/// loaded from `folder` first; `tell` hears of the steps.
pub fn open(choice: Choice, folder: &Path, tell: &mut dyn FnMut(&str)) -> Result<Transport, String> {
    firmware::prepare();
    let mut need = |id| firmware::need(folder, id);
    let adapter = bring_up::bring_up(&mut usb::Usb::new(choice), &mut need, bring_up::Waits::default(), tell)
        .map_err(|e| firmware::with_skipped_files(&e))?;
    Ok(adapter.into_transport())
}
