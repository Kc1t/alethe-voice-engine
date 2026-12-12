//! The app's data folder, as the app passed it on the command line.

use std::path::PathBuf;

use crate::host::AppHandle;

pub fn app_data_dir(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app.data_dir().to_path_buf())
}
