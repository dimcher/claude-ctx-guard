#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Keeps a console window from flashing when the tray starts a helper program.
#[cfg(windows)]
pub fn hide_console(command: &mut std::process::Command) -> &mut std::process::Command {
    use std::os::windows::process::CommandExt;
    command.creation_flags(CREATE_NO_WINDOW)
}

#[cfg(not(windows))]
pub fn hide_console(command: &mut std::process::Command) -> &mut std::process::Command {
    command
}

/// Same as `hide_console`, for a command that runs on the async runtime.
#[cfg(windows)]
pub fn hide_console_async(command: &mut tokio::process::Command) -> &mut tokio::process::Command {
    command.creation_flags(CREATE_NO_WINDOW)
}

#[cfg(not(windows))]
pub fn hide_console_async(command: &mut tokio::process::Command) -> &mut tokio::process::Command {
    command
}

/// The user's home. On Windows `USERPROFILE` wins, as the installer and the CLI read it,
/// since the profile folder Windows reports can differ from it.
#[cfg(windows)]
pub fn home_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("USERPROFILE")
        .filter(|profile| !profile.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(dirs::home_dir)
}

#[cfg(not(windows))]
pub fn home_dir() -> Option<std::path::PathBuf> {
    dirs::home_dir()
}
