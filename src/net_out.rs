//! One picture and its sound sent out as an NDI or OMT source. The list of
//! them is in `net_outs.rs`; the runtimes and what they share with NDI and OMT
//! inputs are in `netvideo.rs`.

use crate::frame::Frame;
use crate::model::Route;
use crate::net_outs::{NetOutCfg, NetSound};
use crate::netvideo::{Net, Sender};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread;
use std::time::{Duration, Instant};

enum Feed {
    Picture(Arc<Frame>),
    Sound(Vec<f32>),
}

/// An NDI or OMT source being sent. Sending happens on its own thread: the
/// mixer and the sound never wait for it.
pub struct NetOut {
    pub net: Net,
    /// The name it started with.
    pub name: String,
    /// Tells it from every other, whatever the list does meanwhile.
    pub(crate) id: u64,
    /// Its place in the project's list.
    pub(crate) entry: Option<usize>,
    pub(crate) route: Route,
    pub(crate) sound: NetSound,
    feed: Option<SyncSender<Feed>>,
    pictures_queued: Arc<AtomicUsize>,
    connections: Arc<AtomicU32>,
    worker: Option<thread::JoinHandle<()>>,
}

impl NetOut {
    /// Sends the program with Master until `follow` says otherwise.
    pub fn start(net: Net, name: &str, fps: u32) -> Result<Self, String> {
        Ok(Self::through(net.sender(name)?, net, name, fps))
    }

    pub(crate) fn through(mut sender: Box<dyn Sender>, net: Net, name: &str, fps: u32) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let (tx, rx) = sync_channel::<Feed>(64);
        let pictures_queued = Arc::new(AtomicUsize::new(0));
        let connections = Arc::new(AtomicU32::new(0));
        let (queued, count) = (pictures_queued.clone(), connections.clone());
        let worker = thread::spawn(move || {
            let mut counted = Instant::now();
            while let Ok(feed) = rx.recv() {
                match feed {
                    Feed::Picture(f) => {
                        queued.fetch_sub(1, Ordering::Relaxed);
                        sender.video(&f, fps);
                    }
                    Feed::Sound(s) => sender.audio(&s),
                }
                if counted.elapsed() > Duration::from_millis(500) {
                    counted = Instant::now();
                    count.store(sender.connections(), Ordering::Relaxed);
                }
            }
        });
        Self {
            net,
            name: name.to_string(),
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            entry: None,
            route: Route::Output,
            sound: NetSound::Master,
            feed: Some(tx),
            pictures_queued,
            connections,
            worker: Some(worker),
        }
    }

    /// Takes the picture and the sound its place in `list` now asks for.
    pub(crate) fn follow(&mut self, list: &[NetOutCfg]) {
        if let Some(cfg) = self.entry.and_then(|n| list.get(n)) {
            (self.route, self.sound) = (cfg.route, cfg.sound);
        }
    }

    pub fn push_video(&self, f: Arc<Frame>) {
        // A slow network loses pictures, never sound: a picture only queues
        // when few are already waiting.
        if self.pictures_queued.fetch_add(1, Ordering::Relaxed) >= 2 {
            self.pictures_queued.fetch_sub(1, Ordering::Relaxed);
            return;
        }
        if self.feed.as_ref().is_none_or(|tx| tx.try_send(Feed::Picture(f)).is_err()) {
            self.pictures_queued.fetch_sub(1, Ordering::Relaxed);
        }
    }

    pub fn push_audio(&self, stereo: &[f32]) {
        if let Some(tx) = &self.feed {
            let _ = tx.try_send(Feed::Sound(stereo.to_vec()));
        }
    }

    /// Connections from receivers as last counted; one receiver may open several.
    pub fn connections(&self) -> u32 {
        self.connections.load(Ordering::Relaxed)
    }
}

impl Drop for NetOut {
    fn drop(&mut self) {
        self.feed = None;
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
