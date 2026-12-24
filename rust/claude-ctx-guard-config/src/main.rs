mod argparse;
mod commands;
mod keys;
mod prompt;
mod recall;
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
    claude-ctx-guard-config recall search <query> [--all] [--limit N]
                                              Search recall's index from the shell
    claude-ctx-guard-config recall report [--days N]
                                              Show how recall was used (default 7 days)
    claude-ctx-guard-config recall vectors fetch
                                              Download the vector model (needs: pip install model2vec)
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

fn needs_python() -> Outcome {
    warn("Meaning search and 'recall vectors fetch' need the Python version of claude-ctx-guard-config.");
    Ok(1)
}

fn recall_command(program: &str, args: &[String]) -> Outcome {
    match args.first().map(String::as_str) {
        Some("search") if args.len() > 1 => recall::recall_search(&args[1..]),
        Some("report") => recall::recall_report(&args[1..]),
        Some("purge") if args.len() == 1 => commands::recall_purge(),
        Some("search") => usage_error(program, "recall search <query> [--all] [--limit N]"),
        Some("vectors") if args.get(1).map(String::as_str) == Some("fetch") => needs_python(),
        _ => usage_error(program, "recall purge"),
    }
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
        "recall" => recall_command(program, &args[1..]),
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
