//! Two threads, or two processes, that change one file. Nobody may read a
//! file as it was before for long: the next change is made from what was read
//! and would put the older keys back.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use bt_api::store::LinkKeyStore;
use bt_store::link_keys::{self, FileLinkKeyStore};
use bt_store::saver::Saver;
use bt_store::secret_files::{self, SecretFiles};

const ADAPTER: [u8; 6] = [0xA1; 6];
const FIRST: [u8; 6] = [1; 6];
const SECOND: [u8; 6] = [2; 6];

/// As the platform layers do it: every writer of a file has the same
/// temporary one
fn to_disk(path: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, data)?;
    std::thread::sleep(Duration::from_micros(300));
    std::fs::rename(&tmp, path)
}

/// One test at a time: they differ in whether there is a saver
fn turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    secret_files::set(SecretFiles { read: |path| std::fs::read(path), write: to_disk });
    TURN.lock().unwrap_or_else(|e| e.into_inner())
}

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let dir = std::env::temp_dir().join(format!("bluecaster-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Folder(dir)
    }

    fn keys(&self) -> PathBuf {
        self.0.join("link_keys.txt")
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

type Keys = Vec<([u8; 6], u8)>;

fn read(file: &Path) -> Keys {
    FileLinkKeyStore::open(file).entries().iter().map(|e| (e.addr, e.key[0])).collect()
}

/// Read without the crate
fn on_disk(file: &Path) -> Keys {
    let text = std::fs::read_to_string(file).unwrap();
    let of = |l: &str| {
        let mut words = l.split_whitespace();
        Some((bt_api::parse_addr(words.next()?)?, u8::from_str_radix(words.next()?.get(..2)?, 16).ok()?))
    };
    text.lines().filter(|l| !l.starts_with('#')).filter_map(of).collect()
}

/// Another process gives the device another key. The file keeps its size and
/// the time of its last write, as clocks do not tell two quick writes apart.
fn rewrite(file: &Path, old: u8, new: u8) {
    let time = std::fs::metadata(file).unwrap().modified().unwrap();
    let key = |k: u8| format!("{k:02x}").repeat(16);
    let text = std::fs::read_to_string(file).unwrap().replace(&key(old), &key(new));
    std::fs::write(file, text).unwrap();
    std::fs::File::options().write(true).open(file).unwrap().set_modified(time).unwrap();
}

fn a_rewrite_with_the_same_size_and_time_is_read(folder: &Folder) {
    let file = folder.keys();
    link_keys::store(&file, &FIRST, &[1; 16], 4);
    assert_eq!(read(&file), [(FIRST, 1)]);
    rewrite(&file, 1, 2);
    assert_eq!(read(&file), [(FIRST, 2)]);
    // The other process's key is not lost with the next change
    link_keys::store(&file, &SECOND, &[3; 16], 4);
    assert_eq!(on_disk(&file), [(FIRST, 2), (SECOND, 3)]);
}

#[test]
fn a_rewrite_shows_without_a_saver() {
    let _turn = turn();
    a_rewrite_with_the_same_size_and_time_is_read(&Folder::new("rewrite-alone"));
}

#[test]
fn a_rewrite_shows_with_a_saver() {
    let _turn = turn();
    let _saver = Saver::start().unwrap();
    a_rewrite_with_the_same_size_and_time_is_read(&Folder::new("rewrite-saver"));
}

/// Without a saver every read is one of the disk, however old the file is
#[test]
fn nothing_is_kept_in_memory_without_a_saver() {
    let _turn = turn();
    let folder = Folder::new("nothing-kept");
    let file = folder.keys();
    link_keys::store(&file, &FIRST, &[1; 16], 4);
    let old = std::time::SystemTime::now() - Duration::from_secs(3600);
    std::fs::File::options().write(true).open(&file).unwrap().set_modified(old).unwrap();
    assert_eq!(read(&file), [(FIRST, 1)]);
    rewrite(&file, 1, 2);
    assert_eq!(read(&file), [(FIRST, 2)]);
}

/// As the core does when the stack did not answer in time and still runs
#[test]
fn two_threads_without_a_saver_lose_no_key() {
    let _turn = turn();
    let folder = Folder::new("two-threads");
    let file = folder.keys();
    for round in 0..200u8 {
        std::thread::scope(|s| {
            for device in [FIRST, SECOND] {
                let file = &file;
                s.spawn(move || link_keys::store(file, &device, &[round; 16], 4));
            }
        });
        let mut keys = read(&file);
        assert_eq!(keys, on_disk(&file), "round {round}");
        keys.sort();
        assert_eq!(keys, [(FIRST, round), (SECOND, round)], "round {round}");
    }
}

/// A device is forgotten while the stack stores the key of another one
#[test]
fn forgetting_a_device_loses_no_new_key_of_another() {
    let _turn = turn();
    let folder = Folder::new("forget-and-pair");
    let shared = folder.keys();
    let saver = Arc::new(Saver::start().unwrap());
    let mut own = FileLinkKeyStore::open_for_adapter(&shared, &ADAPTER).saved_by(Some(saver.clone()));
    let held = link_keys::adapter_file(&shared, &ADAPTER);
    for round in 0..200u8 {
        own.put(&SECOND, &[round; 16], 4);
        own.delete(&SECOND);
        link_keys::store(&shared, &SECOND, &[round; 16], 4);
        std::thread::scope(|s| {
            s.spawn(|| link_keys::forget_except(&shared, Some(&held), &SECOND));
            s.spawn(|| own.put(&FIRST, &[round; 16], 4));
        });
        saver.wait();
        assert_eq!((read(&shared), on_disk(&shared)), (vec![(FIRST, round)], vec![(FIRST, round)]), "round {round}");
        assert_eq!(on_disk(&held), [(FIRST, round)], "round {round}");
    }
}
