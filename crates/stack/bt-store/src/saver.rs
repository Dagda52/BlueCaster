//! Saves secret files on a thread of its own. A save waits for the disk, for
//! milliseconds as a rule and longer while other programs write. The threads
//! that pace audio cannot wait that long, and they hand their files over
//! here.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;

type Write = Box<dyn FnMut(&Path, &[u8]) + Send>;

#[derive(Default)]
struct Queue {
    /// The latest content of each file, in the order of their first saves
    files: Vec<(PathBuf, Vec<u8>)>,
    /// One is being written
    busy: bool,
    closed: bool,
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    filled: Condvar,
    idle: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Everything handed over is on the disk once this is dropped
pub struct Saver {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Saver {
    /// Start it from a thread without a raised priority: on Linux the new
    /// thread takes that over
    pub fn start() -> std::io::Result<Saver> {
        Saver::with(Box::new(crate::le_bond_file::write))
    }

    fn with(write: Write) -> std::io::Result<Saver> {
        let shared = Arc::<Shared>::default();
        let its = shared.clone();
        let thread = std::thread::Builder::new().name("bond-saver".into()).spawn(move || run(&its, write))?;
        Ok(Saver { shared, thread: Some(thread) })
    }

    /// Never waits for the disk. Content of the same file that still waits
    /// is replaced.
    pub(crate) fn save(&self, path: &Path, data: Vec<u8>) {
        let mut q = self.shared.lock();
        match q.files.iter_mut().find(|f| f.0 == path) {
            Some(f) => f.1 = data,
            None => q.files.push((path.to_path_buf(), data)),
        }
        self.shared.filled.notify_one();
    }

    /// Waits until everything handed over is on the disk. Not for a thread
    /// that paces audio.
    pub fn wait(&self) {
        let q = self.shared.lock();
        let _q = self.shared.idle.wait_while(q, |q| q.busy || !q.files.is_empty()).unwrap_or_else(|e| e.into_inner());
    }
}

impl Drop for Saver {
    fn drop(&mut self) {
        self.shared.lock().closed = true;
        self.shared.filled.notify_one();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(shared: &Shared, mut write: Write) {
    loop {
        let (path, data) = {
            let q = shared.lock();
            let mut q =
                shared.filled.wait_while(q, |q| q.files.is_empty() && !q.closed).unwrap_or_else(|e| e.into_inner());
            if q.files.is_empty() {
                return;
            }
            q.busy = true;
            q.files.remove(0)
        };
        write(&path, &data);
        let mut q = shared.lock();
        q.busy = false;
        if q.files.is_empty() {
            shared.idle.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;
    use std::time::Duration;

    use super::*;

    const WAIT: Duration = Duration::from_secs(10);

    #[test]
    fn a_slow_disk_holds_nobody_up_and_gets_the_latest_content() {
        let (begun, begins) = channel();
        let (go, may_go) = channel::<()>();
        let written = Arc::<Mutex<Vec<(PathBuf, Vec<u8>)>>>::default();
        let its = written.clone();
        let saver = Saver::with(Box::new(move |path, data| {
            let _ = begun.send(());
            let _ = may_go.recv();
            its.lock().unwrap().push((path.into(), data.into()));
        }))
        .unwrap();
        let (a, b) = (Path::new("a"), Path::new("b"));
        saver.wait();
        saver.save(a, vec![1]);
        begins.recv_timeout(WAIT).unwrap();
        // The disk is busy with the first one
        saver.save(a, vec![2]);
        saver.save(b, vec![3]);
        saver.save(a, vec![4]);
        assert!(written.lock().unwrap().is_empty());
        (0..3).for_each(|_| go.send(()).unwrap());
        saver.wait();
        let file = |path: &Path, data: u8| (path.to_path_buf(), vec![data]);
        assert_eq!(*written.lock().unwrap(), [file(a, 1), file(a, 4), file(b, 3)]);
        // The end waits for what is left
        saver.save(b, vec![5]);
        go.send(()).unwrap();
        drop(saver);
        assert_eq!(written.lock().unwrap().last(), Some(&file(b, 5)));
    }
}
