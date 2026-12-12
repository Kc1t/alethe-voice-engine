//! Lines for the app's diagnostics log.

use crate::host::AppHandle;

pub fn append_spawn_log(app: &AppHandle, message: &str) -> Result<(), String> {
    app.log(message);
    Ok(())
}
