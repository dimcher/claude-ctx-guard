mod commands;
mod keys;
mod prompt;
mod resolve;
mod store;
mod surrogates;

use ctx_guard_common::pyout;
use prompt::Prompt;

/// An error Python does not catch: the last line of its traceback, and exit status 1.
#[derive(Debug)]
pub struct Crash(pub String);

/// The exit status a command ends with, or the crash that ended it.
pub type Outcome = Result<u8, Crash>;

const USAGE: &str = "CLI for managing claude-ctx-guard thresholds.

Usage:
    claude-ctx-guard-config show              Show effective values with sources
    claude-ctx-guard-config set <key> <value> Set a threshold with validation
    claude-ctx-guard-config reset [key]       Remove override(s) from config.json
    claude-ctx-guard-config preset <name>     Apply conservative|balanced|aggressive
    claude-ctx-guard-config wizard            Interactive guided setup
    claude-ctx-guard-config recall purge      Delete recall's index (recall.db) and saved state
";

pub use ctx_guard_common::pyout::{say, warn};

fn usage_error(program: &str, shape: &str) -> Outcome {
    warn(&format!("Usage: {program} {shape}"));
    Ok(1)
}

fn unknown_command(command: &str) -> Outcome {
    warn(&format!(
        "\x1b[31mUnknown command '{command}'. Run without args for usage.\x1b[0m"
    ));
    Ok(1)
}

fn dispatch(program: &str, args: &[String]) -> Outcome {
    let Some(command) = args.first() else {
        say(USAGE);
        return Ok(0);
    };
    let mut prompt = Prompt::new();
    match command.as_str() {
        "show" => commands::show(),
        "set" if args.len() != 3 => usage_error(program, "set <key> <value>"),
        "set" => commands::set_value(&args[1], &args[2], store::DUMP_DEPTH),
        "reset" => commands::reset(args.get(1).map(String::as_str), &mut prompt),
        "preset" if args.len() != 2 => {
            usage_error(program, "preset <conservative|balanced|aggressive>")
        }
        "preset" => commands::apply_preset(&args[1], store::DUMP_DEPTH),
        "wizard" => commands::wizard(&mut prompt),
        "recall" if args[1..] != ["purge"] => usage_error(program, "recall purge"),
        "recall" => commands::recall_purge(),
        other => unknown_command(other),
    }
}

fn finish(outcome: Outcome) -> ! {
    match outcome {
        Ok(status) => pyout::exit(i64::from(status)),
        Err(Crash(line)) => pyout::crash(&line),
    }
}

fn main() {
    let mut argv = std::env::args_os().map(|arg| arg.to_string_lossy().into_owned());
    let program = argv.next().unwrap_or_default();
    let args: Vec<String> = argv.collect();
    finish(dispatch(&program, &args))
}
