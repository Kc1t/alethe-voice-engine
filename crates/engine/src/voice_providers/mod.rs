//! Cloud speech providers: the shared parts come from `alethe-voice-common`; speech-to-text and
//! text-to-speech requests run here.

pub use alethe_voice_common::providers::*;

pub mod stt_cloud;
pub mod tts_cloud;

/// Keys stay in the app's keychain; the engine asks for one each time it needs it.
pub mod keys {
    use super::CloudProvider;
    use crate::host::AppHandle;

    pub(crate) async fn read_key_async(
        app: &AppHandle,
        provider: CloudProvider,
    ) -> Result<Option<String>, String> {
        app.provider_key(provider).await
    }
}
