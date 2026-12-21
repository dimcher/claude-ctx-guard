use crate::py::{dict, text};
use ctx_guard_common::pyjson::Value;
use ctx_guard_common::pyobj::py_str;
use std::path::Path;

/// The hook scripts that have a compiled twin, in sorted order; each binary has the same name.
const COMPILED_HOOKS: [&str; 8] = [
    "bash-budget",
    "context-guard",
    "ctx-status",
    "ctxwarn",
    "idle-compact",
    "output-budget",
    "recall",
    "session-snapshot",
];

pub struct Compiled {
    pub switched_off: bool,
    pub switch_source: &'static str,
    pub key: Option<String>,
    pub hooks: Vec<(&'static str, &'static str)>,
}

/// Where `CTX_GUARD_COMPILED` comes from and whether it is `off`: settings.json's env wins over
/// the shell.
fn compiled_switch(env: &[(String, Value)]) -> (&'static str, bool) {
    match env.iter().find(|(k, _)| k == "CTX_GUARD_COMPILED") {
        Some((_, value)) => ("settings.json", py_str(value) == "off"),
        None => ("this shell", shell_switch_off()),
    }
}

fn shell_switch_off() -> bool {
    std::env::var_os("CTX_GUARD_COMPILED").is_some_and(|value| value == "off")
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    unsafe { libc::access(c_path.as_ptr(), libc::X_OK) == 0 }
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.exists()
}

fn implementation(bin_dir: &Path, binary: &str, off: bool) -> &'static str {
    if off {
        "python (CTX_GUARD_COMPILED=off)"
    } else if is_executable(&bin_dir.join(format!("{binary}{}", std::env::consts::EXE_SUFFIX))) {
        "rust"
    } else {
        "python (no binary)"
    }
}

pub fn compiled_summary(env: &[(String, Value)], key: Option<String>, bin_dir: &Path) -> Compiled {
    let (switch_source, switched_off) = compiled_switch(env);
    Compiled {
        switched_off,
        switch_source,
        key,
        hooks: COMPILED_HOOKS
            .iter()
            .map(|hook| (*hook, implementation(bin_dir, hook, switched_off)))
            .collect(),
    }
}

impl Compiled {
    pub fn value(&self) -> Value {
        let hooks = self
            .hooks
            .iter()
            .map(|(hook, runs_as)| (hook.to_string(), text(runs_as)))
            .collect();
        dict(vec![
            ("switched_off", Value::Bool(self.switched_off)),
            ("switch_source", text(self.switch_source)),
            ("key", self.key.as_deref().map_or(Value::Null, text)),
            ("hooks", Value::Dict(hooks)),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_env_wins_and_only_the_exact_text_off_counts() {
        let env = |v: Value| vec![("CTX_GUARD_COMPILED".to_string(), v)];
        assert_eq!(compiled_switch(&env(text("off"))), ("settings.json", true));
        assert_eq!(compiled_switch(&env(text("OFF"))), ("settings.json", false));
        assert_eq!(compiled_switch(&env(Value::Null)), ("settings.json", false));
    }

    #[test]
    fn a_missing_binary_runs_as_python() {
        let dir = Path::new("/nonexistent-bin-dir");
        assert_eq!(implementation(dir, "ctxwarn", false), "python (no binary)");
        assert_eq!(
            implementation(dir, "ctxwarn", true),
            "python (CTX_GUARD_COMPILED=off)"
        );
    }
}
