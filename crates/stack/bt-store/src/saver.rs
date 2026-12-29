//! Saves the files of this crate on a thread of its own. A save waits for the
//! disk, for milliseconds as a rule and longer while other programs write.
//! The threads that pace audio cannot wait that long, and they hand their
//! files over here.
//!
//! The process has one such thread, whichever stack hands files over: two
//! would not keep the order of a file they share. What waits for it is what
//! this crate reads ([`read`]), so nobody sees a file as it was before.
//!
//! Many changes begin with a read of the same file. That can take as long as
//! a write: a virus scanner looks at a file that was just written, and a
//! secret one is decrypted. So the content is kept in memory, too, and good
//! for as long as the file on the disk is the same.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::SystemTime;

/// Writes a file, or logs why it cannot
pub(crate) type Write = fn(&Path, &[u8]) -> Result<(), ()>;

/// A file's content; None: the file goes
type Content = Option<Arc<[u8]>>;

struct Change {
    path: PathBuf,
    content: Content,
    write: Write,
}

struct Queue {
    /// The latest change of each file, in the order of their first ones
    files: Vec<Change>,
    /// The one being made
    writing: Option<(PathBuf, Content)>,
    /// The thread runs
    started: bool,
}

impl Queue {
    /// The latest change of a file that is not done; None: there is none
    fn change_of(&self, path: &Path) -> Option<Content> {
        let queued = self.files.iter().find(|f| f.path == path).map(|f| f.content.clone());
        queued.or_else(|| self.writing.as_ref().filter(|w| w.0 == path).map(|w| w.1.clone()))
    }
}

struct Shared {
    queue: Mutex<Queue>,
    filled: Condvar,
    /// A change is done
    advanced: Condvar,
}

static SHARED: Shared = Shared {
    queue: Mutex::new(Queue { files: Vec::new(), writing: None, started: false }),
    filled: Condvar::new(),
    advanced: Condvar::new(),
};

/// When a file was written, and its size
type Version = (SystemTime, u64);

struct Kept {
    path: PathBuf,
    version: Version,
    data: Arc<[u8]>,
}

/// What the files on the disk hold, of those read or written so far
static KEPT: Mutex<Vec<Kept>> = Mutex::new(Vec::new());

fn version(path: &Path) -> Option<Version> {
    let file = std::fs::metadata(path).ok()?;
    Some((file.modified().ok()?, file.len()))
}

fn kept(path: &Path) -> Option<Arc<[u8]>> {
    let now = version(path)?;
    let kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    kept.iter().find(|k| k.path == path && k.version == now).map(|k| k.data.clone())
}

/// None: read it again
fn keep(path: &Path, content: Option<(Version, Arc<[u8]>)>) {
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    kept.retain(|k| k.path != path);
    kept.extend(content.map(|(version, data)| Kept { path: path.to_path_buf(), version, data }));
}

/// The file was changed without [`save`]
pub(crate) fn changed(path: &Path) {
    keep(path, None);
}

fn write_now(path: &Path, data: Arc<[u8]>, write: Write) {
    let written = write(path, &data).is_ok();
    keep(path, version(path).filter(|_| written).map(|v| (v, data)));
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The right to hand files over: the thread runs. Everything handed over is
/// on the disk once this is dropped.
pub struct Saver(());

impl Saver {
    /// Call it on a thread without a raised priority: on Linux the new thread
    /// takes that over
    pub fn start() -> io::Result<Saver> {
        let mut q = SHARED.lock();
        if !q.started {
            std::thread::Builder::new().name("pairing-saver".into()).spawn(run)?;
            q.started = true;
        }
        Ok(Saver(()))
    }

    /// For a caller without one: if the thread runs, the disk is waited for
    /// when this is dropped, and not under the caller's locks
    pub(crate) fn running() -> Option<Arc<Saver>> {
        SHARED.lock().started.then(|| Arc::new(Saver(())))
    }

    /// Waits until everything handed over is on the disk. Not for a thread
    /// that paces audio.
    pub fn wait(&self) {
        settle();
    }

    /// Never waits for the disk. A change of the same file that still waits
    /// is replaced.
    fn hand_over(&self, path: &Path, content: Content, write: Write) {
        let mut q = SHARED.lock();
        match q.files.iter_mut().find(|f| f.path == path) {
            Some(f) => (f.content, f.write) = (content, write),
            None => q.files.push(Change { path: path.to_path_buf(), content, write }),
        }
        SHARED.filled.notify_one();
    }

    /// The file goes, after what was handed over before
    pub(crate) fn remove(&self, path: &Path) {
        self.hand_over(path, None, |_, _| Ok(()));
    }
}

impl Drop for Saver {
    fn drop(&mut self) {
        self.wait();
    }
}

fn run() {
    loop {
        let q = SHARED.lock();
        let mut q = SHARED.filled.wait_while(q, |q| q.files.is_empty()).unwrap_or_else(|e| e.into_inner());
        let Change { path, content, write } = q.files.remove(0);
        q.writing = Some((path.clone(), content.clone()));
        drop(q);
        match content {
            Some(data) => write_now(&path, data, write),
            // Only files that are read again from their device
            None => {
                let _ = std::fs::remove_file(&path);
                changed(&path);
            }
        }
        SHARED.lock().writing = None;
        SHARED.advanced.notify_all();
    }
}

/// Waits until nothing waits for the disk: before files are changed without
/// the thread
pub(crate) fn settle() {
    wait_while(|q| !q.files.is_empty() || q.writing.is_some());
}

fn wait_while(busy: impl Fn(&Queue) -> bool) {
    let _q = SHARED.advanced.wait_while(SHARED.lock(), |q| busy(q)).unwrap_or_else(|e| e.into_inner());
}

/// Through the thread, or without one here and now
pub(crate) fn save(saver: Option<&Arc<Saver>>, path: &Path, data: Vec<u8>, write: Write) {
    match saver {
        Some(saver) => saver.hand_over(path, Some(data.into()), write),
        None => {
            // Of this file only: the caller may hold a lock
            wait_while(|q| q.change_of(path).is_some());
            write_now(path, data.into(), write);
        }
    }
}

/// What waits for the disk; None: nothing of this file
fn waiting(path: &Path) -> Option<Content> {
    SHARED.lock().change_of(path)
}

/// The file's latest content: what waits for the disk, or else what `disk`
/// reads
pub(crate) fn read(path: &Path, disk: impl FnOnce(&Path) -> io::Result<Vec<u8>>) -> io::Result<Vec<u8>> {
    match waiting(path) {
        Some(Some(data)) => Ok(data.to_vec()),
        Some(None) => Err(io::ErrorKind::NotFound.into()),
        None => {
            if let Some(data) = kept(path) {
                return Ok(data.to_vec());
            }
            // From before the read: a change meanwhile shows
            let version = version(path);
            let data = disk(path)?;
            keep(path, version.map(|v| (v, data.as_slice().into())));
            Ok(data)
        }
    }
}

pub(crate) fn exists(path: &Path) -> bool {
    waiting(path).map_or_else(|| path.exists(), |content| content.is_some())
}

/// For the tests of the stores
#[cfg(test)]
pub(crate) mod busy_disk {
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::time::Duration;

    use super::*;

    const WAIT: Duration = Duration::from_secs(10);

    type Ends = (Sender<()>, Receiver<()>);
    static ENDS: Mutex<Option<Ends>> = Mutex::new(None);
    /// One test at a time
    static TURN: Mutex<()> = Mutex::new(());

    /// The disk takes nothing until this is dropped
    pub struct BusyDisk {
        go: Option<Sender<()>>,
        _turn: MutexGuard<'static, ()>,
    }

    impl BusyDisk {
        pub fn new(saver: &Saver) -> BusyDisk {
            let turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
            let (begun, begins) = channel();
            let (go, may_go) = channel();
            *ENDS.lock().unwrap() = Some((begun, may_go));
            saver.hand_over(Path::new("busy disk"), Some(Arc::default()), |_, _| {
                let ends = ENDS.lock().unwrap().take();
                if let Some((begun, may_go)) = ends {
                    let _ = begun.send(());
                    let _ = may_go.recv();
                }
                Ok(())
            });
            begins.recv_timeout(WAIT).unwrap();
            BusyDisk { go: Some(go), _turn: turn }
        }
    }

    impl Drop for BusyDisk {
        fn drop(&mut self) {
            self.go = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::busy_disk::BusyDisk;
    use super::*;

    static WRITTEN: Mutex<Vec<(PathBuf, Vec<u8>)>> = Mutex::new(Vec::new());

    fn note(path: &Path, data: &[u8]) -> Result<(), ()> {
        WRITTEN.lock().unwrap().push((path.into(), data.into()));
        Ok(())
    }

    #[test]
    fn a_file_is_read_again_only_when_it_changed() {
        let file = std::env::temp_dir().join(format!("bluecaster-kept-{}", std::process::id()));
        let reads = std::cell::Cell::new(0);
        let get = || {
            let count = |path: &Path| {
                reads.set(reads.get() + 1);
                std::fs::read(path)
            };
            (read(&file, count).ok(), reads.take())
        };
        assert_eq!(get(), (None, 1));
        save(None, &file, vec![1], |path, data| std::fs::write(path, data).map_err(|_| ()));
        assert_eq!(get(), (Some(vec![1]), 0));
        // Not what a write had that failed
        save(None, &file, vec![2], |_, _| Err(()));
        assert_eq!((get(), get()), ((Some(vec![1]), 1), (Some(vec![1]), 0)));
        // Changed by others
        std::fs::write(&file, [3, 4]).unwrap();
        assert_eq!((get(), get()), ((Some(vec![3, 4]), 1), (Some(vec![3, 4]), 0)));
        std::fs::remove_file(&file).unwrap();
        assert_eq!(get(), (None, 1));
    }

    #[test]
    fn a_slow_disk_holds_nobody_up_and_gets_the_latest_content() {
        let saver = Arc::new(Saver::start().unwrap());
        let (a, b, c) = (Path::new("a"), Path::new("b"), Path::new("c"));
        let put = |path, data| save(Some(&saver), path, vec![data], note);
        let latest = |path| read(path, |_| Ok(vec![0])).ok();
        let busy = BusyDisk::new(&saver);
        put(a, 1);
        put(b, 2);
        put(a, 3);
        put(c, 4);
        saver.remove(c);
        assert!(WRITTEN.lock().unwrap().is_empty());
        // Readers get what waits
        assert_eq!((latest(a), latest(b), latest(c)), (Some(vec![3]), Some(vec![2]), None));
        assert!(exists(a) && !exists(c));
        drop(busy);
        saver.wait();
        let file = |path: &Path, data: u8| (path.to_path_buf(), vec![data]);
        assert_eq!(*WRITTEN.lock().unwrap(), [file(a, 3), file(b, 2)]);
        // From here on the disk is asked
        assert!(latest(a) == Some(vec![0]) && !exists(a));

        // A write without the thread comes after what waits
        let busy = BusyDisk::new(&saver);
        put(a, 5);
        let direct = std::thread::spawn(|| save(None, Path::new("a"), vec![6], note));
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!direct.is_finished());
        drop(busy);
        direct.join().unwrap();
        assert_eq!(WRITTEN.lock().unwrap()[2..], [file(a, 5), file(a, 6)]);

        // The end waits for what is left
        put(b, 7);
        drop(saver);
        assert_eq!(WRITTEN.lock().unwrap().last(), Some(&file(b, 7)));
    }
}
