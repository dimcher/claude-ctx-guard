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

pub use ctx_guard_common::win_realpath as realpath;
