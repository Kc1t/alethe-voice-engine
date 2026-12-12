//! Turns a call from the app into the matching command. Each method keeps the name and the
//! arguments of the app command it replaces, so the app forwards the webview's arguments as they
//! came (camelCase keys, as Tauri passes them).

use std::sync::Arc;

use alethe_voice_common::protocol::Reply;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::host::{Host, State};
use crate::speech::{self, SpeechState, SttProvider};
use crate::speech_hub::search::SearchQuery;
use crate::speech_hub::{self, HubState};
use crate::tts::{self, TtsProvider};
use crate::voice_servers;

/// Everything the commands share for the life of the engine.
#[derive(Default)]
pub struct Engine {
    pub speech: SpeechState,
    pub hub: HubState,
}

impl Engine {
    pub fn is_busy(&self) -> bool {
        self.speech.is_busy()
    }
}

/// Every method the engine answers.
#[cfg(test)]
pub const METHODS: &[&str] = &[
    "speech_list_models",
    "speech_list_input_devices",
    "speech_model_states",
    "speech_download_model",
    "speech_pause_download",
    "speech_cancel_download",
    "speech_delete_model",
    "speech_start_capture",
    "speech_prepare_vad",
    "speech_vad_status",
    "speech_capture_level",
    "speech_stop_capture",
    "speech_prepare",
    "speech_stop_and_transcribe",
    "speech_transcribe_partial",
    "speech_transcribe",
    "speech_hub_search",
    "speech_hub_resolve",
    "tts_speak",
    "tts_prefetch",
    "tts_stop",
    "tts_pause",
    "tts_resume",
    "tts_set_muted",
    "tts_voices",
    "voice_servers_test",
];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelId {
    model_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartCapture {
    #[serde(default)]
    device_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Prepare {
    #[serde(default)]
    provider: Option<SttProvider>,
    model_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StopAndTranscribe {
    #[serde(default)]
    provider: Option<SttProvider>,
    model_id: String,
    #[serde(default)]
    usage: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Transcribe {
    model_id: String,
    samples: Vec<f32>,
    sample_rate: u32,
}

#[derive(Deserialize)]
struct HubSearch {
    query: SearchQuery,
}

#[derive(Deserialize)]
struct HubResolve {
    repo: String,
}

#[derive(Deserialize)]
struct Speak {
    text: String,
    #[serde(default)]
    voice: Option<String>,
    #[serde(default)]
    rate: Option<f32>,
    #[serde(default)]
    provider: Option<TtsProvider>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    server: Option<String>,
}

#[derive(Deserialize)]
struct Muted {
    muted: bool,
}

#[derive(Deserialize)]
struct Voices {
    #[serde(default)]
    provider: Option<TtsProvider>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    server: Option<String>,
}

#[derive(Deserialize)]
struct ServerId {
    id: String,
}

fn args<T: DeserializeOwned>(method: &str, params: Value) -> Result<T, String> {
    let params = if params.is_null() {
        Value::Object(Default::default())
    } else {
        params
    };
    serde_json::from_value(params)
        .map_err(|error| format!("invalid arguments for {method}: {error}"))
}

fn done<T: Serialize>(id: u64, result: Result<T, String>) -> Reply {
    Reply::from_result(id, result)
}

/// Runs a command that blocks (mic, disk) off the async workers.
async fn blocking<T: Serialize + Send + 'static>(
    id: u64,
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Reply {
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => done(id, result),
        Err(_) => Reply::err(id, "the command stopped unexpectedly"),
    }
}

/// Answers call `id`. Unknown methods fail with a message naming them.
pub async fn call(engine: Arc<Engine>, host: Host, id: u64, method: &str, params: Value) -> Reply {
    macro_rules! parse {
        ($ty:ty) => {
            match args::<$ty>(method, params) {
                Ok(args) => args,
                Err(error) => return Reply::err(id, error),
            }
        };
    }
    let app = host;
    match method {
        "speech_list_models" => blocking(id, move || Ok(speech::speech_list_models(app))).await,
        "speech_list_input_devices" => blocking(id, speech::speech_list_input_devices).await,
        "speech_model_states" => done(
            id,
            speech::speech_model_states(app, State(&engine.speech)).await,
        ),
        "speech_download_model" => {
            let a = parse!(ModelId);
            done(
                id,
                speech::speech_download_model(
                    app,
                    State(&engine.speech),
                    State(&engine.hub),
                    a.model_id,
                )
                .await,
            )
        }
        "speech_pause_download" => {
            let a = parse!(ModelId);
            done(
                id,
                Ok(speech::speech_pause_download(
                    State(&engine.speech),
                    a.model_id,
                )),
            )
        }
        "speech_cancel_download" => {
            let a = parse!(ModelId);
            done(
                id,
                speech::speech_cancel_download(app, State(&engine.speech), a.model_id).await,
            )
        }
        "speech_delete_model" => {
            let a = parse!(ModelId);
            blocking(id, move || {
                speech::speech_delete_model(app, State(&engine.speech), a.model_id)
            })
            .await
        }
        "speech_start_capture" => {
            let a = parse!(StartCapture);
            blocking(id, move || {
                speech::speech_start_capture(app, State(&engine.speech), a.device_id)
            })
            .await
        }
        "speech_prepare_vad" => done(id, speech::speech_prepare_vad(app).await),
        "speech_vad_status" => done(id, Ok(speech::speech_vad_status(State(&engine.speech)))),
        "speech_capture_level" => done(id, Ok(speech::speech_capture_level(State(&engine.speech)))),
        "speech_stop_capture" => {
            blocking(id, move || {
                speech::speech_stop_capture(State(&engine.speech))
            })
            .await
        }
        "speech_prepare" => {
            let a = parse!(Prepare);
            done(
                id,
                speech::speech_prepare(app, State(&engine.speech), a.provider, a.model_id).await,
            )
        }
        "speech_stop_and_transcribe" => {
            let a = parse!(StopAndTranscribe);
            done(
                id,
                speech::speech_stop_and_transcribe(
                    app,
                    State(&engine.speech),
                    a.provider,
                    a.model_id,
                    a.usage,
                )
                .await,
            )
        }
        "speech_transcribe_partial" => {
            let a = parse!(ModelId);
            done(
                id,
                speech::speech_transcribe_partial(app, State(&engine.speech), a.model_id).await,
            )
        }
        "speech_transcribe" => {
            let a = parse!(Transcribe);
            done(
                id,
                speech::speech_transcribe(
                    app,
                    State(&engine.speech),
                    a.model_id,
                    a.samples,
                    a.sample_rate,
                )
                .await,
            )
        }
        "speech_hub_search" => {
            let a = parse!(HubSearch);
            done(
                id,
                speech_hub::speech_hub_search(State(&engine.hub), a.query).await,
            )
        }
        "speech_hub_resolve" => {
            let a = parse!(HubResolve);
            done(
                id,
                speech_hub::speech_hub_resolve(State(&engine.hub), a.repo).await,
            )
        }
        "tts_speak" => {
            let a = parse!(Speak);
            done(
                id,
                tts::tts_speak(app, a.text, a.voice, a.rate, a.provider, a.model, a.server).await,
            )
        }
        "tts_prefetch" => {
            let a = parse!(Speak);
            done(
                id,
                tts::tts_prefetch(app, a.text, a.voice, a.rate, a.provider, a.model).await,
            )
        }
        "tts_stop" => done(id, tts::tts_stop(app).await),
        "tts_pause" => done(id, tts::tts_pause()),
        "tts_resume" => done(id, tts::tts_resume()),
        "tts_set_muted" => {
            let a = parse!(Muted);
            done(id, tts::tts_set_muted(a.muted))
        }
        "tts_voices" => {
            let a = parse!(Voices);
            done(
                id,
                tts::tts_voices(app, a.provider, a.model, a.server).await,
            )
        }
        "voice_servers_test" => {
            let a = parse!(ServerId);
            done(id, voice_servers::test::voice_servers_test(app, a.id).await)
        }
        other => Reply::err(id, format!("unknown method: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn ask(method: &str, params: Value) -> Result<String, String> {
        let dir =
            std::env::temp_dir().join(format!("alethe-voice-dispatch-{}", std::process::id()));
        let (host, _frames) = crate::host::tests::host(&dir);
        let engine = Arc::new(Engine::default());
        call(engine, host, 1, method, params)
            .await
            .into_result()
            .map(|raw| raw.get().to_string())
    }

    #[tokio::test]
    async fn unknown_methods_are_named() {
        assert_eq!(
            ask("rm_rf", Value::Null).await.unwrap_err(),
            "unknown method: rm_rf"
        );
    }

    #[tokio::test]
    async fn arguments_use_the_webview_names() {
        let error = ask(
            "speech_pause_download",
            serde_json::json!({ "model_id": "x" }),
        )
        .await
        .unwrap_err();
        assert!(
            error.starts_with("invalid arguments for speech_pause_download"),
            "{error}"
        );
        assert_eq!(
            ask(
                "speech_pause_download",
                serde_json::json!({ "modelId": "x" })
            )
            .await
            .unwrap(),
            "false"
        );
    }

    #[tokio::test]
    async fn calls_without_arguments_take_null() {
        assert_eq!(
            ask("speech_capture_level", Value::Null).await.unwrap(),
            "0.0"
        );
        assert_eq!(ask("speech_vad_status", Value::Null).await.unwrap(), "null");
    }

    #[test]
    fn every_method_is_listed_once() {
        let mut names = METHODS.to_vec();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), METHODS.len());
    }
}
