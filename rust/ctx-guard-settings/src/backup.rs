use crate::failure::Failure;
use crate::pypath::{exists, realpath, split};
use regex::Regex;
use std::cmp::Ordering;
use std::fs;

pub const BACKUP_KEEP: usize = 5;

/// Saves `<real settings>.bak.<time_ns>` next to the real file, then keeps the newest five.
pub fn backup_settings(path: &str) -> Result<(), Failure> {
    let target = realpath(path);
    let backup = free_backup_name(&target);
    copy2(&target, &backup)?;
    prune_backups(&target)
}

fn time_ns() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos())
}

fn free_backup_name(target: &str) -> String {
    let mut stamp = time_ns();
    while exists(&format!("{target}.bak.{stamp}")) {
        stamp += 1;
    }
    format!("{target}.bak.{stamp}")
}

/// `shutil.copy2`: the bytes, the permission bits and the access and modification times.
#[cfg(unix)]
fn copy2(source: &str, destination: &str) -> Result<(), Failure> {
    use std::fs::{File, FileTimes};
    use std::os::unix::fs::PermissionsExt;
    let meta = fs::metadata(source).map_err(|error| Failure::os(&error, source))?;
    File::open(source).map_err(|error| Failure::os(&error, source))?;
    fs::copy(source, destination).map_err(|error| Failure::os(&error, destination))?;
    let times = FileTimes::new()
        .set_accessed(
            meta.accessed()
                .map_err(|error| Failure::os(&error, source))?,
        )
        .set_modified(
            meta.modified()
                .map_err(|error| Failure::os(&error, source))?,
        );
    let mode = meta.permissions().mode() & 0o7777;
    set_mode(destination, mode | 0o200)?;
    File::options()
        .write(true)
        .open(destination)
        .and_then(|file| file.set_times(times))
        .map_err(|error| Failure::os(&error, destination))?;
    set_mode(destination, mode)
}

/// The copy is made writable for a moment so its times can be set, as `os.utime` does by path
/// even on a read-only file.
#[cfg(unix)]
fn set_mode(path: &str, mode: u32) -> Result<(), Failure> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(|error| Failure::os(&error, path))
}

/// `shutil.copy2` on Windows, where Python hands the copy to the system's `CopyFile2`: the bytes,
/// the attributes (read-only among them) and the modification time come over together. Its
/// errors name no file. On access denied Python copies by hand instead, as `copy_by_hand` does.
#[cfg(windows)]
fn copy2(source: &str, destination: &str) -> Result<(), Failure> {
    match fs::copy(source, destination) {
        Ok(_) => Ok(()),
        Err(error) if error.raw_os_error() == Some(ERROR_ACCESS_DENIED) => {
            copy_by_hand(source, destination)
        }
        Err(error) => Err(Failure::os_bare(&error)),
    }
}

#[cfg(windows)]
const ERROR_ACCESS_DENIED: i32 = 5;

/// `shutil.copyfile` then `shutil.copystat`: `open()` on each side reports an errno and one name.
#[cfg(windows)]
fn copy_by_hand(source: &str, destination: &str) -> Result<(), Failure> {
    use std::fs::File;
    let mut reader = File::open(source).map_err(|error| Failure::crt(&error, source))?;
    let mut writer =
        File::create(destination).map_err(|error| Failure::crt(&error, destination))?;
    std::io::copy(&mut reader, &mut writer).map_err(|error| Failure::crt_bare(&error))?;
    drop(writer);
    copy_stat(source, destination)
}

#[cfg(windows)]
fn copy_stat(source: &str, destination: &str) -> Result<(), Failure> {
    use std::fs::{File, FileTimes};
    let meta = fs::metadata(source).map_err(|error| Failure::os(&error, source))?;
    let times = FileTimes::new()
        .set_accessed(
            meta.accessed()
                .map_err(|error| Failure::os(&error, source))?,
        )
        .set_modified(
            meta.modified()
                .map_err(|error| Failure::os(&error, source))?,
        );
    File::options()
        .write(true)
        .open(destination)
        .and_then(|file| file.set_times(times))
        .map_err(|error| Failure::os(&error, destination))?;
    let mut permissions = fs::metadata(destination)
        .map_err(|error| Failure::os(&error, destination))?
        .permissions();
    permissions.set_readonly(meta.permissions().readonly());
    fs::set_permissions(destination, permissions).map_err(|error| Failure::os(&error, destination))
}

/// A backup's stamp as Python's `int()` reads it: Unicode digits, leading zeros dropped.
#[derive(PartialEq, Eq)]
struct Stamp(String);

impl Ord for Stamp {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0
            .len()
            .cmp(&other.0.len())
            .then_with(|| self.0.cmp(&other.0))
    }
}

impl PartialOrd for Stamp {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn digit_value(c: char, digit: &Regex) -> char {
    if c.is_ascii_digit() {
        return c;
    }
    let is_digit = |code: u32| char::from_u32(code).is_some_and(|d| digit.is_match(&d.to_string()));
    let mut zero = c as u32;
    while zero > 0 && is_digit(zero - 1) {
        zero -= 1;
    }
    char::from(b'0' + ((c as u32 - zero) % 10) as u8)
}

fn stamp_of(digits: &str, digit: &Regex) -> Stamp {
    let ascii: String = digits.chars().map(|c| digit_value(c, digit)).collect();
    let trimmed = ascii.trim_start_matches('0');
    Stamp(if trimmed.is_empty() { "0" } else { trimmed }.to_string())
}

fn existing_backups(target: &str) -> Result<Vec<(Stamp, String)>, Failure> {
    let (directory, name) = split(target);
    let pattern = Regex::new(&format!(r"^{}\.bak\.(\d+)$", regex::escape(name)))
        .map_err(|error| Failure::raised("re.error", error.to_string()))?;
    let digit =
        Regex::new(r"^\d$").map_err(|error| Failure::raised("re.error", error.to_string()))?;
    let listed = if directory.is_empty() {
        "."
    } else {
        &directory
    };
    let entries = fs::read_dir(listed).map_err(|error| Failure::os(&error, listed))?;
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(entry_name) = file_name.to_str() else {
            continue;
        };
        if let Some(captures) = pattern.captures(entry_name) {
            found.push((stamp_of(&captures[1], &digit), join(&directory, entry_name)));
        }
    }
    Ok(found)
}

fn join(directory: &str, name: &str) -> String {
    if directory.is_empty() || directory.ends_with('/') {
        format!("{directory}{name}")
    } else {
        format!("{directory}/{name}")
    }
}

/// The oldest backup is the settings from before the first install, so it is always kept.
fn prune_backups(target: &str) -> Result<(), Failure> {
    let mut backups = existing_backups(target)?;
    backups.sort();
    let surplus = backups.len().saturating_sub(BACKUP_KEEP + 1);
    for (_, old) in backups.into_iter().skip(1).take(surplus) {
        fs::remove_file(&old).map_err(|error| Failure::os(&error, &old))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{stamp_of, Stamp};
    use regex::Regex;

    #[test]
    fn stamps_compare_as_numbers() {
        let digit = Regex::new(r"^\d$").unwrap();
        assert!(stamp_of("10", &digit) > stamp_of("9", &digit));
        assert!(stamp_of("007", &digit) == Stamp("7".to_string()));
        assert!(stamp_of("\u{663}", &digit) == Stamp("3".to_string()));
    }
}
