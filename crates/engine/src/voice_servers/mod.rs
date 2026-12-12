//! Text-to-speech servers the person runs themselves. The app keeps the list and the keys; the
//! engine asks it for one server at a time.

pub use alethe_voice_common::servers::*;

pub mod client;
pub mod test;

use self::error::ServerErrorKind;
use self::store::VoiceServer;
use crate::host::AppHandle;

/// A saved server of the active profile with its key. `Missing` when the id names none, `Other`
/// when the app could not read the list or the key.
pub async fn find_active(
    app: &AppHandle,
    id: &str,
) -> Result<(VoiceServer, Option<String>), ServerErrorKind> {
    match app.voice_server(id).await {
        Ok(Some(found)) => Ok((found.server, found.key)),
        Ok(None) => Err(ServerErrorKind::Missing),
        Err(_) => Err(ServerErrorKind::Other),
    }
}

/// The voices of a saved server; empty when it is unknown, unreachable or lists none.
pub async fn voices_for(app: &AppHandle, id: &str) -> Vec<String> {
    let Ok((server, key)) = find_active(app, id).await else {
        return Vec::new();
    };
    client::voices(&server, key.as_deref())
        .await
        .unwrap_or_default()
}
