//! Alethe's voice engine: speech-to-text, text-to-speech, voice activity detection and model
//! downloads, run as a child process of the app so the app itself carries none of it.
//!
//! Usage: `alethe-voice-engine --data-dir <app data folder>`. The engine speaks the protocol in
//! `alethe_voice_common::protocol` over stdin and stdout and logs to stderr. It exits when the app
//! closes stdin, or by itself once it has been idle for a while; the app starts it again on the
//! next call.

mod audio_out;
mod diagnostics;
mod dispatch;
mod host;
mod jev;
mod paths;
mod speech;
mod speech_capture;
mod speech_cloud;
mod speech_download;
mod speech_hub;
mod speech_layout;
mod speech_vad;
mod tts;
mod tts_local;
mod voice_providers;
mod voice_servers;

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use alethe_voice_common::protocol::{Frame, Reply, ENGINE_CLOSING, PROTOCOL_VERSION};

use crate::dispatch::Engine;
use crate::host::Host;

/// How long the engine stays up with nothing to do. Its models hold hundreds of megabytes.
const DEFAULT_IDLE: Duration = Duration::from_secs(10 * 60);

struct Options {
    data_dir: PathBuf,
    idle: Duration,
}

fn parse_options(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut data_dir = None;
    let mut idle = DEFAULT_IDLE;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--data-dir" => data_dir = args.next().map(PathBuf::from),
            "--idle-secs" => {
                let value = args.next().ok_or("--idle-secs needs a number")?;
                let secs: u64 = value.parse().map_err(|_| "--idle-secs needs a number")?;
                idle = Duration::from_secs(secs);
            }
            "--version" => {
                println!("{}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    let data_dir = data_dir.ok_or("--data-dir is required")?;
    Ok(Options { data_dir, idle })
}

fn main() {
    let options = match parse_options(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("alethe-voice-engine: {error}");
            std::process::exit(2);
        }
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let code = runtime.block_on(run(options));
    // Background work (a playback thread, a download) must not keep the process alive.
    runtime.shutdown_timeout(Duration::from_secs(1));
    std::process::exit(code);
}

/// Writes frames to stdout, one per line, until every sender is gone.
fn spawn_writer(frames: mpsc::Receiver<Frame>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let stdout = std::io::stdout();
        let mut out = stdout.lock();
        for frame in frames {
            let Ok(line) = serde_json::to_string(&frame) else {
                continue;
            };
            if writeln!(out, "{line}").and_then(|_| out.flush()).is_err() {
                return;
            }
        }
    })
}

/// Reads frames from stdin on a thread of its own; the channel closes with stdin.
fn spawn_reader() -> tokio::sync::mpsc::UnboundedReceiver<Result<Frame, String>> {
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            let Ok(line) = line else { return };
            if line.trim().is_empty() {
                continue;
            }
            let frame = serde_json::from_str::<Frame>(&line).map_err(|error| error.to_string());
            if sender.send(frame).is_err() {
                return;
            }
        }
    });
    receiver
}

async fn run(options: Options) -> i32 {
    let (out, frames) = mpsc::channel();
    let writer = spawn_writer(frames);
    let host = Host::new(options.data_dir, out);
    let _ = host.send(Frame::Hello {
        protocol: PROTOCOL_VERSION,
        version: env!("CARGO_PKG_VERSION").to_string(),
    });
    let engine = Arc::new(Engine::default());
    let closing = Arc::new(AtomicBool::new(false));
    let in_flight = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut incoming = spawn_reader();
    let mut ticker = tokio::time::interval(Duration::from_secs(5).min(options.idle));

    loop {
        tokio::select! {
            frame = incoming.recv() => {
                let Some(frame) = frame else { break };
                match frame {
                    Ok(Frame::Call { id, method, params }) => {
                        if closing.load(Ordering::SeqCst) {
                            let _ = host.send(Frame::Reply(Reply::err(id, ENGINE_CLOSING)));
                            continue;
                        }
                        host.touch();
                        in_flight.fetch_add(1, Ordering::SeqCst);
                        let (engine, host, in_flight) =
                            (Arc::clone(&engine), host.clone(), Arc::clone(&in_flight));
                        tokio::spawn(async move {
                            let reply = dispatch::call(engine, host.clone(), id, &method, params).await;
                            let _ = host.send(Frame::Reply(reply));
                            host.touch();
                            in_flight.fetch_sub(1, Ordering::SeqCst);
                        });
                    }
                    Ok(Frame::HostReply(reply)) => host.resolve(reply),
                    Ok(_) => {}
                    Err(error) => eprintln!("alethe-voice-engine: unreadable frame: {error}"),
                }
            }
            _ = ticker.tick() => {
                let idle = host.last_activity().elapsed() >= options.idle
                    && in_flight.load(Ordering::SeqCst) == 0
                    && !engine.is_busy();
                if idle {
                    closing.store(true, Ordering::SeqCst);
                    break;
                }
            }
        }
    }

    host.fail_pending();
    crate::audio_out::stop_and_release();
    drop(host);
    drop(engine);
    // The writer ends once the last sender (held by tasks still running) is gone; don't wait
    // for a stuck one.
    let _ = tokio::time::timeout(
        Duration::from_secs(2),
        tokio::task::spawn_blocking(move || writer.join()),
    )
    .await;
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(args: &[&str]) -> Result<Options, String> {
        parse_options(args.iter().map(|arg| arg.to_string()))
    }

    #[test]
    fn the_data_dir_is_required() {
        assert!(options(&[]).is_err());
        let parsed = options(&["--data-dir", "/data"]).unwrap();
        assert_eq!(parsed.data_dir, PathBuf::from("/data"));
        assert_eq!(parsed.idle, DEFAULT_IDLE);
    }

    #[test]
    fn idle_time_can_be_shortened() {
        let parsed = options(&["--data-dir", "/d", "--idle-secs", "3"]).unwrap();
        assert_eq!(parsed.idle, Duration::from_secs(3));
        assert!(options(&["--data-dir", "/d", "--idle-secs", "soon"]).is_err());
        assert!(options(&["--data-dir", "/d", "--verbose"]).is_err());
    }
}
