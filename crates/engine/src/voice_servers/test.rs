//! The connection test the server form runs: reach the server, check the key, list its voices.

use serde::Serialize;

use super::error::ServerErrorKind;
use super::{client, find_active, netpolicy};
use crate::host::AppHandle;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerTest {
    pub ok: bool,
    pub reason: Option<ServerErrorKind>,
    pub voices: Vec<String>,
    pub loopback: bool,
}

pub async fn voice_servers_test(app: AppHandle, id: String) -> Result<ServerTest, String> {
    let failed = |reason, loopback| ServerTest {
        ok: false,
        reason: Some(reason),
        voices: Vec::new(),
        loopback,
    };
    let (server, key) = match find_active(&app, &id).await {
        Ok(found) => found,
        Err(ServerErrorKind::Missing) => return Ok(failed(ServerErrorKind::Missing, true)),
        Err(kind) => return Ok(failed(kind, true)),
    };
    let loopback = match netpolicy::parse_base(&server.base_url) {
        Ok(url) => match netpolicy::resolve(&url).await {
            Ok(target) => target.loopback,
            Err(kind) => return Ok(failed(kind, true)),
        },
        Err(kind) => return Ok(failed(kind, true)),
    };
    if let Err(kind) = client::health(&server, key.as_deref()).await {
        return Ok(failed(kind, loopback));
    }
    let voices = client::voices(&server, key.as_deref())
        .await
        .unwrap_or_default();
    Ok(ServerTest {
        ok: true,
        reason: None,
        voices,
        loopback,
    })
}

#[cfg(test)]
mod tests {
    use alethe_voice_common::protocol::{Frame, Reply};
    use alethe_voice_common::testutil::tiny_wav;

    use super::*;
    use crate::voice_providers::tts_cloud::decode_audio;

    #[test]
    fn wav_replies_decode() {
        let pcm = decode_audio(&tiny_wav(16_000, &[0, 8000, -8000, 0])).expect("wav decodes");
        assert_eq!(pcm.sample_rate, 16_000);
        assert_eq!(pcm.samples.len(), 4);
        assert!(decode_audio(b"not audio").is_err());
    }

    #[tokio::test]
    async fn an_unknown_server_fails_as_missing() {
        let dir = std::env::temp_dir();
        let (host, frames) = crate::host::tests::host(&dir);
        let answering = host.clone();
        tokio::spawn(async move {
            loop {
                if let Ok(Frame::HostCall { id, .. }) = frames.try_recv() {
                    answering.resolve(Reply::ok(id, &()));
                    return;
                }
                tokio::task::yield_now().await;
            }
        });
        let result = voice_servers_test(host, "srv_missing".into())
            .await
            .unwrap();
        assert!(!result.ok);
        assert_eq!(result.reason, Some(ServerErrorKind::Missing));
    }
}
