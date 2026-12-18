use crate::anomalies::{detect_anomalies, Anomaly};
use crate::budgets::{budget_summary, BudgetFiles, Budgets};
use crate::compiled::{compiled_summary, Compiled};
use crate::hooks::{hook_reports, hooks_value, HookReport};
use crate::load::{log_entries, outcomes, outcomes_in_window, rust_key, settings, settings_env};
use crate::py::{count, dict, text};
use crate::sends::{idle_compact_sends, Sends};
use crate::sessions::{session_summary, sessions_value, Sessions};
use crate::signals::{signal_staleness, staleness_value, Signal};
use crate::suggestions::{prompt_suggestion_anomaly, prompt_suggestions_off};
use ctx_guard_common::pyjson::Value;
use ctx_guard_common::pynum::Crash;
use std::path::{Path, PathBuf};

/// The files the report reads, all under the home folder.
pub struct Paths {
    log: PathBuf,
    signals: PathBuf,
    outcomes: PathBuf,
    trim_check: PathBuf,
    compact_points: PathBuf,
    bin_dir: PathBuf,
    settings: PathBuf,
    rust_key: PathBuf,
}

impl Paths {
    pub fn under(home: &Path) -> Paths {
        let state = home.join(".claude").join("context-guard");
        Paths {
            log: state.join("log.jsonl"),
            signals: state.join("signals"),
            outcomes: state.join("session-outcomes.jsonl"),
            trim_check: state.join("trim-check.json"),
            compact_points: state.join("compact-points.json"),
            bin_dir: home.join(".claude").join("scripts").join("bin"),
            settings: home.join(".claude").join("settings.json"),
            rust_key: state.join("rust-binaries.key"),
        }
    }
}

pub struct Report {
    pub days: String,
    pub generated_at: String,
    pub log_entries: usize,
    pub hooks: Vec<HookReport>,
    pub signals: Vec<Signal>,
    pub anomalies: Vec<Anomaly>,
    pub sessions: Option<Sessions>,
    pub budgets: Budgets,
    pub compiled: Compiled,
    pub sends: Sends,
}

/// How far back the report looks: a cutoff in seconds, recomputed from the clock per file.
pub trait Window {
    fn cutoff(&self) -> Result<f64, Crash>;
}

pub fn generate_report(days: &str, window: &impl Window, paths: &Paths) -> Result<Report, Crash> {
    let entries = log_entries(&paths.log, window.cutoff()?)?;
    let hooks = hook_reports(&entries)?;
    let signals = signal_staleness(&paths.signals);
    let mut anomalies = detect_anomalies(&entries)?;
    let sessions = session_summary(&outcomes(&paths.outcomes)?)?;
    let settings = settings(&paths.settings)?;
    let env = settings_env(&settings);
    anomalies.extend(prompt_suggestion_anomaly(
        &entries,
        prompt_suggestions_off(&settings, &env),
    ));
    let files = BudgetFiles {
        trim_check: &paths.trim_check,
        compact_points: &paths.compact_points,
    };
    let budgets = budget_summary(&entries, &files)?;
    let compiled = compiled_summary(&env, rust_key(&paths.rust_key)?, &paths.bin_dir);
    let recent_outcomes = outcomes_in_window(&paths.outcomes, window.cutoff()?)?;
    let sends = idle_compact_sends(&entries, &recent_outcomes)?;
    Ok(Report {
        days: days.to_string(),
        generated_at: crate::clock::local_now_text(),
        log_entries: entries.len(),
        hooks,
        signals,
        anomalies,
        sessions,
        budgets,
        compiled,
        sends,
    })
}

impl Report {
    pub fn period(&self) -> String {
        format!("last {} days", self.days)
    }

    pub fn value(&self) -> Value {
        dict(vec![
            ("period", text(&self.period())),
            ("generated_at", text(&self.generated_at)),
            ("log_entries", count(self.log_entries)),
            ("hooks", hooks_value(&self.hooks)),
            ("signal_staleness", staleness_value(&self.signals)),
            (
                "anomalies",
                Value::List(self.anomalies.iter().map(Anomaly::value).collect()),
            ),
            ("sessions", sessions_value(&self.sessions)),
            ("budgets", self.budgets.value()),
            ("compiled", self.compiled.value()),
            ("idle_compact_sends", self.sends.value()),
        ])
    }
}
