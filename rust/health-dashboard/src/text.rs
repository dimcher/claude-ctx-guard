use crate::budgets::Budgets;
use crate::compiled::Compiled;
use crate::hooks::HookReport;
use crate::report::Report;
use crate::sends::Sends;
use crate::sessions::Sessions;
use crate::signals::Signal;
use ctx_guard_common::pyfmt::{general, percent};
use ctx_guard_common::pyjson::Value;
use ctx_guard_common::pynum::{Crash, Num};
use ctx_guard_common::pyobj::{py_min, py_str, sort_by_key, text_cmp};
use ctx_guard_common::pystdout::Printer;
use std::io::Write;

type Out<'a, W> = &'a mut Printer<W>;

fn print_header<W: Write>(out: Out<W>, report: &Report) -> Result<(), Crash> {
    out.print(&format!(
        "=== Auto-Compact Health Dashboard ({}) ===",
        report.period()
    ))?;
    out.print(&format!("Generated: {}", report.generated_at))?;
    out.print(&format!("Log entries analyzed: {}", report.log_entries))?;
    out.print("")
}

fn print_hook<W: Write>(out: Out<W>, hook: &HookReport) -> Result<(), Crash> {
    out.print(&format!(
        "  {}: {} invocations, {} errors",
        py_str(&hook.hook.raw),
        hook.invocations,
        percent(hook.error_rate, 1)
    ))?;
    let mut results = hook.results.clone();
    sort_by_key(&mut results, |(k, _)| &k.raw)?;
    for (result, n) in &results {
        out.print(&format!("    {}: {}", py_str(&result.raw), n))?;
    }
    if let Some([p50, p95, p99]) = &hook.timing {
        out.print(&format!(
            "    timing: p50={}ms p95={}ms p99={}ms",
            p50.text(),
            p95.text(),
            p99.text()
        ))?;
    }
    Ok(())
}

fn print_hooks<W: Write>(out: Out<W>, hooks: &[HookReport]) -> Result<(), Crash> {
    out.print("--- Hook Statistics ---")?;
    for hook in hooks {
        print_hook(out, hook)?;
    }
    out.print("")
}

fn print_compiled<W: Write>(out: Out<W>, compiled: &Compiled) -> Result<(), Crash> {
    out.print("--- Compiled Hooks ---")?;
    let key = compiled.key.as_deref().unwrap_or("none recorded");
    out.print(&format!("  Content key: {key}"))?;
    if compiled.switched_off {
        out.print(&format!(
            "  CTX_GUARD_COMPILED=off (from {}): every hook runs as Python",
            compiled.switch_source
        ))?;
    }
    for (hook, runs_as) in &compiled.hooks {
        out.print(&format!("  {hook}: {runs_as}"))?;
    }
    out.print("")
}

/// `f"{seconds:g}s"`, or `n/a`; an int is turned into a float first.
fn format_seconds(seconds: &Option<Num>) -> Result<String, Crash> {
    match seconds {
        None => Ok("n/a".to_string()),
        Some(n) => Ok(format!("{}s", general(n.to_f64()?))),
    }
}

fn shown_results(sends: &Sends) -> String {
    let shown: Vec<String> = sends
        .results
        .iter()
        .chain(&sends.worker_errors)
        .filter(|(_, n)| *n > 0)
        .map(|(name, n)| format!("{name}: {n}"))
        .collect();
    if shown.is_empty() {
        "no worker results".to_string()
    } else {
        shown.join(", ")
    }
}

fn confirm_rate_text(rate: Option<f64>) -> String {
    rate.map_or("n/a (nothing sent)".to_string(), |r| percent(r, 0))
}

fn print_sends<W: Write>(out: Out<W>, sends: &Sends) -> Result<(), Crash> {
    out.print("--- Idle-Compact Sends ---")?;
    out.print(&format!("  {}", shown_results(sends)))?;
    for (reason, n) in &sends.refusal_reasons {
        out.print(&format!("  Refused ({reason}): {n}"))?;
    }
    for (busy, n) in &sends.top_busy_matches {
        out.print(&format!("    busy match: {busy} x{n}"))?;
    }
    for (other, n) in &sends.top_other_results {
        out.print(&format!("    other result: {other} x{n}"))?;
    }
    out.print(&format!(
        "  Confirm rate: {}",
        confirm_rate_text(sends.confirm_rate)
    ))?;
    out.print(&format!(
        "  Sent to confirmed: median {}, max {}",
        format_seconds(&sends.median_seconds)?,
        format_seconds(&sends.max_seconds)?
    ))?;
    if let Some(note) = &sends.note {
        out.print(&format!("  {note}"))?;
    }
    out.print("")
}

fn print_signals<W: Write>(out: Out<W>, signals: &[Signal]) -> Result<(), Crash> {
    out.print("--- Signal Staleness ---")?;
    for signal in signals {
        let status = if signal.is_stale() { "STALE" } else { "OK" };
        let age = signal.age_human().unwrap_or_else(|| "unknown".to_string());
        out.print(&format!("  {}: {age} [{status}]", signal.source))?;
    }
    if signals.is_empty() {
        out.print("  No signals found")?;
    }
    out.print("")
}

fn print_anomalies<W: Write>(out: Out<W>, report: &Report) -> Result<(), Crash> {
    out.print("--- Anomalies ---")?;
    for anomaly in &report.anomalies {
        out.print(&format!("  [{}] {}", anomaly.kind, anomaly.description))?;
    }
    if report.anomalies.is_empty() {
        out.print("  None detected")?;
    }
    out.print("")
}

fn by_text<T: Clone>(pairs: &[(String, T)]) -> Vec<(String, T)> {
    let mut sorted = pairs.to_vec();
    sorted.sort_by(|a, b| text_cmp(&a.0, &b.0));
    sorted
}

/// `min(points) if points else '-'` as an f-string prints it.
fn lowest(points: &[Value]) -> Result<String, Crash> {
    if points.is_empty() {
        return Ok("-".to_string());
    }
    Ok(py_str(py_min(points)?))
}

fn print_budgets<W: Write>(out: Out<W>, b: &Budgets) -> Result<(), Crash> {
    out.print("--- Output Budgets ---")?;
    out.print(&format!(
        "  Bash: {} trims, {} bytes spilled",
        b.bash_trims,
        b.bash_bytes_spilled.text()
    ))?;
    out.print(&format!(
        "  MCP:  {} trims, {} bytes kept out of context",
        b.mcp_trims,
        b.mcp_bytes_cut.text()
    ))?;
    for (version, honored) in by_text(&b.trim_verdicts) {
        let verdict = if honored.truthy() {
            "honored"
        } else {
            "NOT honored, wrapper back on"
        };
        out.print(&format!("  Bash trim on Claude Code {version}: {verdict}"))?;
    }
    for (window, points) in by_text(&b.compact_points) {
        out.print(&format!(
            "  Compact points (window {window}): {} recorded, lowest {}",
            points.len(),
            lowest(&points)?
        ))?;
    }
    if b.cache_wait_candidates > 0 {
        out.print(&format!(
            "  Cache-timed wait (IDLE_COMPACT_CACHE_WAIT=log): would have applied {} times",
            b.cache_wait_candidates
        ))?;
    }
    out.print("")
}

fn print_sessions<W: Write>(out: Out<W>, sessions: &Option<Sessions>) -> Result<(), Crash> {
    out.print("--- Session Outcomes ---")?;
    let Some(s) = sessions else {
        return out.print("  No session outcomes recorded yet");
    };
    out.print(&format!(
        "  Total: {} | Compacted: {} ({})",
        s.total, s.compacted, s.compact_rate
    ))?;
    match s.avg_tokens.as_deref() {
        Some(avg) if avg != "0" => out.print(&format!("  Avg tokens: {avg}")),
        _ => Ok(()),
    }
}

/// The human-readable report, line by line; a line Python cannot print stops it there.
pub fn print_text_report<W: Write>(out: Out<W>, report: &Report) -> Result<(), Crash> {
    print_header(out, report)?;
    print_hooks(out, &report.hooks)?;
    print_compiled(out, &report.compiled)?;
    print_sends(out, &report.sends)?;
    print_signals(out, &report.signals)?;
    print_anomalies(out, report)?;
    print_budgets(out, &report.budgets)?;
    print_sessions(out, &report.sessions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seconds_print_in_general_format() {
        assert_eq!(format_seconds(&None).unwrap(), "n/a");
        assert_eq!(format_seconds(&Some(Num::small(12))).unwrap(), "12s");
        assert_eq!(
            format_seconds(&Some(Num::Float(1.5e-5))).unwrap(),
            "1.5e-05s"
        );
    }

    #[test]
    fn the_lowest_point_is_a_dash_without_points() {
        assert_eq!(lowest(&[]).unwrap(), "-");
        let points = vec![Value::Int("9".into()), Value::Int("3".into())];
        assert_eq!(lowest(&points).unwrap(), "3");
        assert!(lowest(&[Value::Int("1".into()), Value::Null]).is_err());
    }
}
