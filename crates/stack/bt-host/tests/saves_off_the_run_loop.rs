//! BTstack's thread also paces the audio, so it never waits for the disk to
//! save a pairing. Whoever changes a pairing for a user still gets an answer
//! only once it is saved, and a stack that stopped has saved everything.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use bt_api::ImportedLeBond;
use bt_hci::{HciBackend, TransportKind, TransportSource, Upstream, UsbNeeds};
use bt_host::{A2dpSetup, BtHost, HostConfig, LeKeysConfig};
use bt_store::secret_files::{self, SecretFiles};
use bt_store::{le_bond_file, le_import, link_keys};
use media_queue::stats::LinkStats;

const COMMAND: u8 = 1;
const EVENT: u8 = 4;
const ADAPTER: [u8; 6] = [0x00, 0xA2, 0xD0, 0, 0, 0x11];
const OTHER_ADAPTER: [u8; 6] = [0x00, 0xA2, 0xD0, 0, 0, 0x12];
const FIRST: [u8; 6] = [0x00, 0xA2, 0xD0, 0, 0, 0x21];
const SECOND: [u8; 6] = [0x00, 0xA2, 0xD0, 0, 0, 0x22];
const FROM_WINDOWS: [u8; 6] = [0x00, 0xA2, 0xD0, 0, 0, 0x23];

/// A controller that answers every command
#[derive(Debug, Default)]
struct Adapter;

#[derive(Default)]
struct Controller(Option<Upstream>);

impl TransportSource for Adapter {
    fn kind(&self) -> TransportKind {
        TransportKind::Tcp
    }

    fn backend(&self, _: UsbNeeds) -> Box<dyn HciBackend> {
        Box::<Controller>::default()
    }
}

impl HciBackend for Controller {
    fn is_async(&self) -> bool {
        false
    }

    fn open(&mut self, upstream: Upstream) -> Result<(), String> {
        self.0 = Some(upstream);
        Ok(())
    }

    fn close(&mut self) {
        self.0 = None;
    }

    fn send(&mut self, packet_type: u8, packet: &[u8]) -> bool {
        if packet_type != COMMAND {
            return true;
        }
        let ret: Vec<u8> = match u16::from_le_bytes([packet[0], packet[1]]) {
            0x1001 => vec![0x0C, 0, 0, 0x0C, 0xF1, 0x05, 0, 0],
            0x1002 => vec![0; 64],
            // LE Supported (Controller)
            0x1003 => vec![0, 0, 0, 0, 0x40, 0, 0, 0],
            0x1005 => vec![0xFD, 0x03, 0, 8, 0, 0, 0],
            0x1009 => ADAPTER.iter().rev().copied().collect(),
            0x0C14 => vec![0; 248],
            0x2002 => vec![0xFB, 0x00, 1],
            0x2003 => vec![0; 8],
            0x200F => vec![8],
            _ => vec![],
        };
        let mut event = vec![0x0E, ret.len() as u8 + 4, 1, packet[0], packet[1], 0];
        event.extend(ret);
        if let Some(upstream) = &self.0 {
            upstream.deliver(EVENT, &event);
        }
        true
    }
}

/// Whether the disk takes nothing for now
static BUSY: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());
/// The threads that wrote files
static WRITERS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// It is until this is dropped, also by a check that fails
struct BusyDisk;

impl BusyDisk {
    fn new() -> BusyDisk {
        *BUSY.0.lock().unwrap() = true;
        BusyDisk
    }
}

impl Drop for BusyDisk {
    fn drop(&mut self) {
        *BUSY.0.lock().unwrap() = false;
        BUSY.1.notify_all();
    }
}

fn write(path: &Path, data: &[u8]) -> std::io::Result<()> {
    WRITERS.lock().unwrap().push(std::thread::current().name().unwrap_or("").to_owned());
    drop(BUSY.1.wait_while(BUSY.0.lock().unwrap(), |busy| *busy).unwrap());
    std::fs::write(path, data)
}

/// The first byte of the device's key, read without bt-store
fn on_disk(file: &Path, device: &[u8; 6]) -> Option<u8> {
    let text = std::fs::read_to_string(file).ok()?;
    let line = text.lines().find(|l| l.split(' ').next().and_then(bt_api::parse_addr) == Some(*device))?;
    u8::from_str_radix(line.split(' ').nth(1)?.get(..2)?, 16).ok()
}

struct Files {
    keys: PathBuf,
    bonds: PathBuf,
    imported: PathBuf,
}

fn start(files: &Files) -> BtHost {
    let mut c = HostConfig::new(A2dpSetup::default());
    c.link_key_file = Some(files.keys.clone());
    c.le_keys =
        Some(LeKeysConfig { bonds_file: files.bonds.clone(), imported_bonds_file: Some(files.imported.clone()) });
    BtHost::start(c, Box::new(Adapter), Arc::new(LinkStats::default())).unwrap()
}

const A_WHILE: Duration = Duration::from_millis(300);

/// BTstack runs once per process: one test
#[test]
fn a_pairing_is_saved_beside_the_run_loop() {
    secret_files::set(SecretFiles { read: |path| std::fs::read(path), write });
    let dir = std::env::temp_dir().join(format!("bluecaster-host-saves-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let files = Files {
        keys: dir.join("link_keys.txt"),
        bonds: dir.join("le_audio_bonds.tlv"),
        imported: dir.join("windows_le_keys.txt"),
    };
    let own = link_keys::adapter_file(&files.keys, &ADAPTER);
    let others = link_keys::adapter_file(&files.keys, &OTHER_ADAPTER);
    link_keys::store_for_adapter(&files.keys, Some(&OTHER_ADAPTER), &FIRST, &[9; 16], 4);
    let bond = ImportedLeBond {
        identity_addr_type: 0,
        identity_addr: FROM_WINDOWS,
        irk: [7; 16],
        ltk: [8; 16],
        key_size: 16,
        ediv: 0,
        rand: [0; 8],
        authenticated: false,
        secure_connection: true,
    };
    le_import::add(&files.imported, le_import::PendingLeBond { classic: FROM_WINDOWS, bond });

    let host = start(&files);
    // The keys from Windows are in the adapter's file before theirs goes
    let bonds = std::fs::read(le_bond_file::adapter_file(&files.bonds, &ADAPTER)).unwrap();
    assert_eq!(le_bond_file::parse(&bonds).iter().map(|b| b.addr).collect::<Vec<_>>(), [FROM_WINDOWS]);
    assert!(!files.imported.exists());

    // A busy disk: the caller waits, BTstack's thread does not
    WRITERS.lock().unwrap().clear();
    std::thread::scope(|s| {
        let busy = BusyDisk::new();
        let stores = s.spawn(|| host.store_link_key(FIRST, [1; 16], 4));
        std::thread::sleep(A_WHILE);
        assert!(!stores.is_finished());
        assert!(host.le_keys(FROM_WINDOWS).is_some_and(|k| k.is_ok()), "BTstack's thread is held up");
        // Nobody reads the older key
        assert_eq!(link_keys::entries_for_adapter(&files.keys, Some(&ADAPTER))[0].key, [1; 16]);
        assert_eq!((on_disk(&own, &FIRST), on_disk(&files.keys, &FIRST)), (Some(9), Some(9)));
        drop(busy);
        assert!(stores.join().unwrap());
    });
    assert_eq!((on_disk(&own, &FIRST), on_disk(&files.keys, &FIRST)), (Some(1), Some(1)));

    // Taken out and put back
    let backup = host.take_pairing(FIRST, true, true).unwrap();
    assert_eq!((backup.link_key, on_disk(&own, &FIRST)), (Some(([1; 16], 4)), None));
    assert_eq!(host.restore_pairing(&backup), Some(1));
    assert_eq!((on_disk(&own, &FIRST), on_disk(&files.keys, &FIRST)), (Some(1), Some(1)));

    // Forgotten in every adapter's file
    assert_eq!(on_disk(&others, &FIRST), Some(9));
    assert!(host.forget_link_key(FIRST));
    assert_eq!([&own, &others, &files.keys].map(|f| on_disk(f, &FIRST)), [None; 3]);
    assert!(host.forget_le_bond(FROM_WINDOWS));
    assert!(le_bond_file::read(&le_bond_file::adapter_file(&files.bonds, &ADAPTER)).unwrap().is_empty());

    // The stop waits for the disk
    std::thread::scope(|s| {
        let busy = BusyDisk::new();
        s.spawn(|| host.store_link_key(SECOND, [2; 16], 4));
        std::thread::sleep(A_WHILE);
        let stops = s.spawn(|| host.shutdown());
        std::thread::sleep(2 * A_WHILE);
        assert!(!stops.is_finished());
        drop(busy);
    });
    assert_eq!((on_disk(&own, &SECOND), on_disk(&files.keys, &SECOND)), (Some(2), Some(2)));
    let writers = std::mem::take(&mut *WRITERS.lock().unwrap());
    assert!(writers.len() >= 8 && writers.iter().all(|w| w != "bt-runloop"), "{writers:?}");

    // The next stack has the key
    let host = start(&files);
    assert_eq!(host.take_pairing(SECOND, true, true).unwrap().link_key, Some(([2; 16], 4)));
    drop(host);
    assert_eq!(on_disk(&own, &SECOND), None);
    let _ = std::fs::remove_dir_all(&dir);
}
