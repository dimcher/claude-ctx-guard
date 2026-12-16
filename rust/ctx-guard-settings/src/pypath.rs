use std::fs;

#[cfg(unix)]
mod posix;
#[cfg(unix)]
pub use posix::{basename, dirname, expand_home, normpath, realpath, split};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{basename, dirname, expand_home, normpath, realpath, split};

pub fn exists(path: &str) -> bool {
    fs::metadata(path).is_ok()
}

pub fn is_dir(path: &str) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_dir())
}
