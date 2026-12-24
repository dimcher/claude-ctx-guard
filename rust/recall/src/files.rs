use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use ctx_guard_common::state_dir;
use recall_core::db::{chmod_private, create_private_dirs_for, DAY_SECONDS};
use recall_core::error::Result;

pub fn stamp_path(name: &str) -> PathBuf {
    state_dir().join(name)
}

/// Make the stamp file, or bump its modified time when it is there.
pub fn touch_stamp(path: &Path) -> Result<()> {
    create_private_dirs_for(path)?;
    let file = OpenOptions::new().create(true).append(true).open(path)?;
    file.set_modified(SystemTime::now())?;
    drop(file);
    chmod_private(path, 0o600);
    Ok(())
}

pub fn clear_stamp(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

/// True when the stamp is missing or older than a day.
pub fn stamp_is_due(path: &Path) -> bool {
    let age = fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok());
    age.is_none_or(|elapsed| elapsed >= Duration::from_secs_f64(DAY_SECONDS))
}
