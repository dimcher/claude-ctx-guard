use crate::pyint::py_strip;
use crate::{now_secs, state_dir};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

pub const SPILL_KEEP_SECONDS: f64 = 3.0 * 24.0 * 3600.0;

/// `CONTEXT_GUARD=off`, in any case and with spaces around it, turns off context-guard,
/// bash-budget and output-budget, as `ctx_guard_hook.context_guard_off` does.
pub fn context_guard_off() -> bool {
    env::var_os("CONTEXT_GUARD")
        .map(|value| value.to_string_lossy().into_owned())
        .is_some_and(|value| py_strip(&value).eq_ignore_ascii_case("off"))
}

pub fn spill_dir() -> PathBuf {
    state_dir().join("spill")
}

fn modified_secs(path: &Path) -> Option<f64> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    modified
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|age| age.as_secs_f64())
}

/// Removes spill files older than `keep_secs`. A folder that cannot be listed is left alone.
pub fn prune_spill(dir: &Path, keep_secs: f64) {
    let cutoff = now_secs() - keep_secs;
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if modified_secs(&path).is_some_and(|at| at < cutoff) {
            let _ = fs::remove_file(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::with_home;

    fn with_guard(value: Option<&str>, check: impl FnOnce()) {
        with_home(|_| {
            match value {
                Some(text) => env::set_var("CONTEXT_GUARD", text),
                None => env::remove_var("CONTEXT_GUARD"),
            }
            check();
            env::remove_var("CONTEXT_GUARD");
        });
    }

    #[test]
    fn off_is_read_in_any_case_with_spaces_around_it() {
        for value in ["off", "OFF", " Off\n", "\u{1f}off\u{3000}"] {
            with_guard(Some(value), || assert!(context_guard_off(), "{value:?}"));
        }
    }

    #[test]
    fn anything_else_leaves_the_hooks_on() {
        for value in [Some(""), Some("of"), Some("off now"), Some("0"), None] {
            with_guard(value, || assert!(!context_guard_off(), "{value:?}"));
        }
    }

    #[test]
    fn a_missing_spill_folder_is_left_alone() {
        prune_spill(Path::new("/nonexistent/ctx-guard-spill"), 0.0);
    }

    #[test]
    fn only_old_spill_files_go() {
        with_home(|home| {
            let dir = home.join("spill");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("fresh.txt"), "x").unwrap();
            prune_spill(&dir, SPILL_KEEP_SECONDS);
            assert!(dir.join("fresh.txt").exists());
            prune_spill(&dir, -60.0);
            assert!(!dir.join("fresh.txt").exists());
        });
    }
}
