//! Builds the warning messages: growth, size and compaction, each with its own cooldown.
use crate::settings::{growth_ceiling, Settings};
use crate::state::{growth, load_state, save_state, whole, State};
use ctx_guard_common::now_secs;
use serde_json::{json, Map, Value};
use std::path::Path;

const GROWTH_RATE_MIN: f64 = 3000.0;
const GROWTH_SAMPLES_MIN: usize = 3;

pub struct Context<'a> {
    pub settings: &'a Settings,
    pub state_path: &'a Path,
    pub size: i64,
    pub compactions: i64,
}

fn size_message(size: i64, unit: char) -> String {
    format!(
        "Context is {}{} tokens. Each turn re-reads all of it. Consider /compact, or /clear if this is a new task.",
        size.div_euclid(1000),
        unit
    )
}

fn compaction_message(compactions: i64) -> String {
    format!(
        "This session has compacted {} times, and each one rewrites the whole cache. Write a short handoff (task, state, next step), run /clear, and continue there.",
        compactions
    )
}

fn growth_message(rate: f64, samples: usize, ceiling: i64, size: i64) -> String {
    let remaining = (ceiling - size).max(0) as f64;
    let turns_left = (remaining / rate) as i64;
    format!(
        "Growth rate is {:.0} tokens/turn over {} samples. At this rate you'll hit the {}K ceiling in ~{} turns.",
        rate,
        samples,
        ceiling.div_euclid(1000),
        turns_left
    )
}

fn already_warned(path: &Path, compactions: i64) -> bool {
    whole(&load_state(path), "warned_at") >= compactions
}

fn remember_warning(path: &Path, compactions: i64) -> Result<(), ()> {
    let mut state = load_state(path);
    state.insert("warned_at".into(), json!(compactions));
    save_state(path, &state).map_err(|_| ())
}

fn cooldowns_of(state: &State) -> Map<String, Value> {
    match state.get("warning_cooldowns") {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    }
}

fn is_cooled_down(cooldowns: &Map<String, Value>, category: &str, window: f64) -> bool {
    let last = cooldowns
        .get(category)
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    now_secs() - last < window
}

fn start_cooldown(cooldowns: &mut Map<String, Value>, category: &str) {
    cooldowns.insert(category.into(), json!(now_secs()));
}

fn growth_warning(
    ctx: &Context,
    state: &State,
    cooldowns: &mut Map<String, Value>,
) -> Result<Option<String>, ()> {
    let (rate, samples) = growth(state);
    let window = ctx.settings.cooldown_seconds;
    if rate <= GROWTH_RATE_MIN
        || samples < GROWTH_SAMPLES_MIN
        || is_cooled_down(cooldowns, "growth", window)
    {
        return Ok(None);
    }
    let ceiling = growth_ceiling().ok_or(())?;
    start_cooldown(cooldowns, "growth");
    Ok(Some(growth_message(rate, samples, ceiling, ctx.size)))
}

fn size_warning(ctx: &Context, cooldowns: &mut Map<String, Value>) -> Option<String> {
    let over = ctx.size as f64 > ctx.settings.threshold;
    if !over || is_cooled_down(cooldowns, "size", ctx.settings.cooldown_seconds) {
        return None;
    }
    start_cooldown(cooldowns, "size");
    Some(size_message(ctx.size, 'K'))
}

fn compaction_warning(
    ctx: &Context,
    cooldowns: &mut Map<String, Value>,
) -> Result<Option<String>, ()> {
    let due = ctx.compactions >= ctx.settings.compaction_limit
        && !already_warned(ctx.state_path, ctx.compactions);
    if !due || is_cooled_down(cooldowns, "compaction", ctx.settings.cooldown_seconds) {
        return Ok(None);
    }
    remember_warning(ctx.state_path, ctx.compactions)?;
    start_cooldown(cooldowns, "compaction");
    Ok(Some(compaction_message(ctx.compactions)))
}

/// The final save writes the state loaded at the start, so the `warned_at` stored by the compaction
/// warning is overwritten again. The Python hook does the same, which is why only the cooldown holds it back.
pub fn adaptive_warnings(ctx: &Context, growth_state: &State) -> Result<Vec<String>, ()> {
    let mut full_state = load_state(ctx.state_path);
    let mut cooldowns = cooldowns_of(&full_state);
    let mut found = Vec::new();
    found.extend(growth_warning(ctx, growth_state, &mut cooldowns)?);
    found.extend(size_warning(ctx, &mut cooldowns));
    found.extend(compaction_warning(ctx, &mut cooldowns)?);
    full_state.insert("warning_cooldowns".into(), Value::Object(cooldowns));
    save_state(ctx.state_path, &full_state).map_err(|_| ())?;
    Ok(found)
}

pub fn legacy_warnings(ctx: &Context) -> Result<Vec<String>, ()> {
    let mut found = Vec::new();
    if ctx.size as f64 > ctx.settings.threshold {
        found.push(size_message(ctx.size, 'k'));
    }
    if ctx.compactions >= ctx.settings.compaction_limit
        && !already_warned(ctx.state_path, ctx.compactions)
    {
        found.push(compaction_message(ctx.compactions));
        remember_warning(ctx.state_path, ctx.compactions)?;
    }
    Ok(found)
}
