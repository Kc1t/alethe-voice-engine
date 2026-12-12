//! The engine's link to the app that started it. It stands in for the app handle the voice code
//! used when it lived inside the app: it emits events, knows the app's data folder, and asks the
//! app for what only the app holds (keys, saved servers).

use std::collections::HashMap;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use alethe_voice_common::protocol::{Frame, HostRequest, Reply, ServerWithKey};
use alethe_voice_common::providers::CloudProvider;
use serde::Serialize;
use serde_json::value::RawValue;
use tokio::sync::oneshot;

/// The name the moved code knows the handle by.
pub type AppHandle = Host;

type MainWork = Box<dyn FnOnce() + Send>;

#[derive(Clone)]
pub struct Host {
    inner: Arc<Inner>,
}

struct Inner {
    data_dir: PathBuf,
    out: mpsc::Sender<Frame>,
    pending: Mutex<HashMap<u64, oneshot::Sender<Reply>>>,
    next_id: AtomicU64,
    main: OnceLock<mpsc::Sender<MainWork>>,
    last_activity: Mutex<Instant>,
}

impl Host {
    /// `out` receives every frame the engine sends; the caller writes them to stdout.
    pub fn new(data_dir: PathBuf, out: mpsc::Sender<Frame>) -> Self {
        Self {
            inner: Arc::new(Inner {
                data_dir,
                out,
                pending: Mutex::new(HashMap::new()),
                next_id: AtomicU64::new(1),
                main: OnceLock::new(),
                last_activity: Mutex::new(Instant::now()),
            }),
        }
    }

    /// The app's data folder; the speech models live in its `speech-models` folder.
    pub fn data_dir(&self) -> &Path {
        &self.inner.data_dir
    }

    pub fn send(&self, frame: Frame) -> Result<(), String> {
        self.inner
            .out
            .send(frame)
            .map_err(|_| "the app is gone".to_string())
    }

    /// Hands `payload` to the app, which emits it to the webview under `event`.
    pub fn emit<S: Serialize>(&self, event: &str, payload: S) -> Result<(), String> {
        self.touch();
        let payload = serde_json::to_value(payload).map_err(|error| error.to_string())?;
        self.send(Frame::Event {
            event: event.to_string(),
            payload,
        })
    }

    /// Marks the engine as in use now, which puts off its idle exit.
    pub fn touch(&self) {
        *self
            .inner
            .last_activity
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Instant::now();
    }

    pub fn last_activity(&self) -> Instant {
        *self
            .inner
            .last_activity
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Sends `request` to the app and waits for its answer.
    pub async fn request(&self, request: HostRequest) -> Result<Box<RawValue>, String> {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        self.pending().insert(id, sender);
        if let Err(error) = self.send(Frame::HostCall { id, request }) {
            self.pending().remove(&id);
            return Err(error);
        }
        receiver
            .await
            .map_err(|_| "the app did not answer".to_string())?
            .into_result()
    }

    /// Delivers the app's answer to the request that is waiting for it.
    pub fn resolve(&self, reply: Reply) {
        if let Some(sender) = self.pending().remove(&reply.id) {
            let _ = sender.send(reply);
        }
    }

    /// Fails every request still waiting, when the app has closed the pipe.
    pub fn fail_pending(&self) {
        self.pending().clear();
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, HashMap<u64, oneshot::Sender<Reply>>> {
        self.inner.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The key saved for `provider`, `None` when there is none.
    pub async fn provider_key(&self, provider: CloudProvider) -> Result<Option<String>, String> {
        let raw = self.request(HostRequest::ProviderKey { provider }).await?;
        serde_json::from_str(raw.get()).map_err(|error| error.to_string())
    }

    /// A saved server of the active profile and its key; `None` when there is no such server.
    pub async fn voice_server(&self, id: &str) -> Result<Option<ServerWithKey>, String> {
        let raw = self
            .request(HostRequest::VoiceServer { id: id.to_string() })
            .await?;
        serde_json::from_str(raw.get()).map_err(|error| error.to_string())
    }

    /// A line for the app's diagnostics log. It is also written to stderr, which the app keeps.
    pub fn log(&self, line: &str) {
        eprintln!("{line}");
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let _ = self.send(Frame::HostCall {
            id,
            request: HostRequest::Log {
                line: line.to_string(),
            },
        });
    }

    /// Runs `work` on the one thread that owns the system speech engine. The app ran this on its
    /// main thread; the engine has no window, so a dedicated thread plays that part.
    pub fn run_on_main_thread<F: FnOnce() + Send + 'static>(&self, work: F) -> Result<(), String> {
        let sender = self.inner.main.get_or_init(|| {
            let (sender, receiver) = mpsc::channel::<MainWork>();
            let _ = std::thread::Builder::new()
                .name("system-voice".into())
                .spawn(move || {
                    while let Ok(work) = receiver.recv() {
                        work();
                    }
                });
            sender
        });
        sender
            .send(Box::new(work))
            .map_err(|_| "the system voice thread stopped".to_string())
    }
}

/// A command's view of a piece of engine state, standing in for the app's managed state.
pub struct State<'a, T>(pub &'a T);

impl<T> Deref for State<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        self.0
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A host whose frames land in the returned receiver.
    pub(crate) fn host(dir: &Path) -> (Host, mpsc::Receiver<Frame>) {
        let (sender, receiver) = mpsc::channel();
        (Host::new(dir.to_path_buf(), sender), receiver)
    }

    #[test]
    fn events_go_out_as_frames() {
        let (host, frames) = host(Path::new("/tmp"));
        host.emit("tts://end", serde_json::json!({ "id": 3 }))
            .unwrap();
        match frames.try_recv().unwrap() {
            Frame::Event { event, payload } => {
                assert_eq!(event, "tts://end");
                assert_eq!(payload["id"], 3);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[tokio::test]
    async fn host_requests_wait_for_the_matching_reply() {
        let (host, frames) = host(Path::new("/tmp"));
        let asker = host.clone();
        let task = tokio::spawn(async move { asker.provider_key(CloudProvider::Openai).await });
        let id = loop {
            if let Ok(Frame::HostCall { id, .. }) = frames.try_recv() {
                break id;
            }
            tokio::task::yield_now().await;
        };
        host.resolve(Reply::ok(id + 100, &"wrong"));
        host.resolve(Reply::ok(id, &"sk-test"));
        assert_eq!(task.await.unwrap().unwrap().as_deref(), Some("sk-test"));
    }

    #[tokio::test]
    async fn a_closed_app_fails_waiting_requests() {
        let (host, frames) = host(Path::new("/tmp"));
        let asker = host.clone();
        let task = tokio::spawn(async move { asker.voice_server("srv_1").await });
        while frames.try_recv().is_err() {
            tokio::task::yield_now().await;
        }
        host.fail_pending();
        assert!(task.await.unwrap().is_err());
    }

    #[test]
    fn main_thread_work_runs_in_order_on_one_thread() {
        let (host, _frames) = host(Path::new("/tmp"));
        let (sender, receiver) = mpsc::channel();
        for n in 0..3 {
            let sender = sender.clone();
            host.run_on_main_thread(move || {
                let _ = sender.send((n, std::thread::current().id()));
            })
            .unwrap();
        }
        let seen: Vec<_> = (0..3).map(|_| receiver.recv().unwrap()).collect();
        assert_eq!(seen.iter().map(|(n, _)| *n).collect::<Vec<_>>(), [0, 1, 2]);
        assert!(seen.iter().all(|(_, thread)| *thread == seen[0].1));
    }
}
