use ctx_guard_common::ntpath;
use std::env;

pub use ntpath::{basename, dirname, normpath, split};

fn env_text(name: &str) -> Option<String> {
    env::var_os(name).map(|value| value.to_string_lossy().into_owned())
}

/// `os.path.expanduser` of `~/<rest>` in Windows Python: `USERPROFILE`, else `HOMEDRIVE` and `HOMEPATH`.
pub fn expand_home(rest: &str) -> String {
    let home = ntpath::user_home(
        env_text("USERPROFILE").as_deref(),
        env_text("HOMEDRIVE").as_deref(),
        env_text("HOMEPATH").as_deref(),
    );
    ntpath::expand_home(home.as_deref(), rest)
}

/// `nt._getfinalpathname`: the path the system opens, with its `\\?\` prefix.
fn final_path(path: &str) -> Result<String, Option<i32>> {
    std::fs::canonicalize(path)
        .map(|found| found.to_string_lossy().into_owned())
        .map_err(|error| error.raw_os_error())
}

/// `os.path.realpath(path)` (not strict) in Windows Python.
pub fn realpath(path: &str) -> String {
    let cwd = env::current_dir()
        .map(|dir| dir.to_string_lossy().into_owned())
        .unwrap_or_default();
    ntpath::realpath(path, &cwd, &final_path)
}
