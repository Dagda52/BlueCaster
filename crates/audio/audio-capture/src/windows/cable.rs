//! A cable's private device in Windows. Only SYSTEM and administrators can
//! open it: BlueCaster's service, or a core that runs elevated.
//!
//! Compiled and tested without a cable; not yet run on the driver.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use audio_driver_proto::{INTERFACE_GUID, cable, ioctl};
use win_sys::driver_port::{self, DriverFile, DriverIo, Guid};
use win_sys::handle_notify::{HandleEvent, HandleNotifier};
use win_sys::usb_isoch::wait_any;

use crate::cable::{Cable, Code, Device, Notice, PENDING_READS, Port, READ_BYTES, Removal};

/// How long the driver may take for a request it answers at once
const ANSWER: Duration = Duration::from_secs(1);
const ERROR_SEM_TIMEOUT: Code = 121;

#[derive(Clone, Copy)]
pub(crate) struct SystemPort;

impl Port for SystemPort {
    type Device = SystemDevice;

    fn cables(&self) -> Result<Vec<Cable>, Code> {
        let (a, b, c, d) = INTERFACE_GUID;
        let devices = driver_port::devices(&Guid::from_values(a, b, c, d))?;
        // The private device is a child of the cable's
        let number = |id: &str| cable::number(&driver_port::parent(id)?);
        Ok(devices.into_iter().map(|d| Cable { number: number(&d.instance_id), path: d.path }).collect())
    }

    fn open(&self, path: &str, removal: &Arc<Removal>) -> Result<SystemDevice, Code> {
        let file = DriverFile::open(path)?;
        let closed = Closed(removal.clone());
        let notices = removal.clone();
        // Without the notices the handle could keep the driver, so no
        // reading without them
        let notifier = HandleNotifier::new(&file, move |event| {
            notices.on_notice(match event {
                HandleEvent::QueryRemove => Notice::QueryRemove,
                HandleEvent::QueryRemoveFailed => Notice::QueryRemoveFailed,
                HandleEvent::RemovePending => Notice::RemovePending,
                HandleEvent::RemoveComplete => Notice::RemoveComplete,
            });
        })?;
        Ok(SystemDevice { reads: VecDeque::new(), file, _closed: closed, _notifier: notifier })
    }

    fn let_go(&self) -> &Mutex<Option<Instant>> {
        static LET_GO: Mutex<Option<Instant>> = Mutex::new(None);
        &LET_GO
    }
}

/// Says that the handle is closed
struct Closed(Arc<Removal>);

impl Drop for Closed {
    fn drop(&mut self) {
        self.0.closed();
    }
}

/// The fields drop in this order: the reads (each keeps the handle open),
/// the handle, the word that it is closed, and then the notifier, whose drop
/// waits for a notice that waits for that word.
pub(crate) struct SystemDevice {
    /// Oldest first, the order in which the driver completes them
    reads: VecDeque<DriverIo>,
    file: DriverFile,
    _closed: Closed,
    _notifier: HandleNotifier,
}

impl SystemDevice {
    /// One request that answers at once, and its answer
    fn call(&self, request: u32, input: &[u8], room: usize) -> Result<Vec<u8>, Code> {
        let mut io = self.file.start(request, input, vec![0; room])?;
        wait_any(&[io.wait_handle()], ANSWER);
        let length = io.poll().unwrap_or(Err(ERROR_SEM_TIMEOUT))?;
        let mut answer = io.take_buffer();
        answer.truncate(length as usize);
        Ok(answer)
    }

    fn send(&mut self, buffer: Vec<u8>) -> Result<(), Code> {
        self.reads.push_back(self.file.start(ioctl::READ, &[], buffer)?);
        Ok(())
    }
}

impl Device for SystemDevice {
    fn ask(&self, request: u32, room: usize) -> Result<Vec<u8>, Code> {
        self.call(request, &[], room)
    }

    fn set_rate(&self, ppb: i32) -> Result<(), Code> {
        self.call(ioctl::SET_RATE, &ppb.to_le_bytes(), 0).map(|_| ())
    }

    fn begin(&mut self) -> Result<(), Code> {
        for _ in 0..PENDING_READS {
            self.send(vec![0; READ_BYTES])?;
        }
        Ok(())
    }

    fn read(&mut self, wait: Duration, take: &mut dyn FnMut(&[u8])) -> Result<bool, Code> {
        let Some(oldest) = self.reads.front_mut() else { return Err(ERROR_SEM_TIMEOUT) };
        wait_any(&[oldest.wait_handle()], wait);
        let Some(result) = oldest.poll() else { return Ok(false) };
        let buffer = oldest.take_buffer();
        self.reads.pop_front();
        take(buffer.get(..result? as usize).unwrap_or_default());
        self.send(buffer)?;
        Ok(true)
    }
}

impl Drop for SystemDevice {
    fn drop(&mut self) {
        // All at once: dropping a read waits for it
        for read in &self.reads {
            read.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lists only; opens nothing
    #[test]
    fn the_cables_can_be_listed() {
        let cables = SystemPort.cables().expect("Windows lists its devices");
        assert!(cables.iter().all(|c| !c.path.is_empty()));
    }
}
