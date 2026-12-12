# Alethe voice engine

The speech engine behind [Alethe](https://github.com/Kc1t/alethe-agents)'s voice plugins:
speech-to-text, text-to-speech, voice activity detection and model downloads, in a program of its
own. Alethe itself ships without any of it and downloads this engine the first time a voice plugin
needs it.

## How Alethe uses it

- **Install.** Alethe downloads the release archive for its platform
  (`alethe-voice-engine-v<version>-<target>.zip` or `.tar.gz`) and its `.sig`, checks the minisign
  signature against the app's updater public key, and unpacks it under
  `<app data>/voice-engine/<version>/`.
- **Run.** Alethe starts `alethe-voice-engine --data-dir <app data>` when a voice call arrives. The
  engine reads models and settings from that directory and closes after 10 minutes without work
  (`--idle-secs` changes this) or when its stdin closes.
- **Protocol.** JSON lines over stdin and stdout, one frame per line. The engine opens with
  `{"hello":{"protocol":1,"version":"<version>"}}`; the app sends `{"call":{id,method,params}}` and
  gets `{"reply":{id,ok}}` or `{"reply":{id,err}}`. The engine sends `{"event":{event,payload}}`
  for progress, and asks the app for API keys and voice servers with `{"host_call":...}`, which the
  app answers with `{"host_reply":...}`. Keys never touch the engine's disk. The frames are defined
  in [`crates/common/src/protocol.rs`](crates/common/src/protocol.rs).

## Layout

- `crates/engine`: the `alethe-voice-engine` binary.
- `crates/common`: `alethe-voice-common`, shared with Alethe: the protocol, the cloud provider
  catalog and the voice server store.

## Building

```
cargo build --release -p alethe-voice-engine
cargo test --workspace
```

On Linux, install `libasound2-dev` and `libspeechd-dev` first. To try a local build in Alethe, set
`ALETHE_VOICE_ENGINE` to the binary's path before starting the app.

## Releasing

Bump the version in `crates/engine/Cargo.toml` and `crates/common/Cargo.toml`, tag it `v<version>`,
then run the Release workflow. It needs the `TAURI_SIGNING_PRIVATE_KEY` and
`TAURI_SIGNING_PRIVATE_KEY_PASSWORD` secrets, the same pair as Alethe's updater. Alethe pins the
engine version it downloads in `src-tauri/src/voice_engine/install.rs`.

## License

AGPL-3.0, like Alethe.
