use std::sync::atomic::{AtomicBool, Ordering};

static PENDING: AtomicBool = AtomicBool::new(false);

/// Whether Ctrl+C came while [`catch`] was in force.
pub fn pending() -> bool {
    PENDING.load(Ordering::SeqCst)
}

/// While alive, Ctrl+C is noted instead of ending the program, as `KeyboardInterrupt` lets
/// Python clean up; dropping it puts the earlier handling back. An ignored Ctrl+C stays ignored,
/// as Python leaves it, so the tools started here ignore it too.
pub struct Catch {
    #[cfg(unix)]
    previous: libc::sighandler_t,
}

#[cfg(unix)]
extern "C" fn note_interrupt(_signal: libc::c_int) {
    PENDING.store(true, Ordering::SeqCst);
}

#[cfg(unix)]
pub fn catch() -> Catch {
    PENDING.store(false, Ordering::SeqCst);
    let handler = note_interrupt as extern "C" fn(libc::c_int) as libc::sighandler_t;
    let previous = unsafe { libc::signal(libc::SIGINT, handler) };
    if previous == libc::SIG_IGN {
        unsafe {
            libc::signal(libc::SIGINT, libc::SIG_IGN);
        }
    }
    Catch { previous }
}

#[cfg(unix)]
impl Drop for Catch {
    fn drop(&mut self) {
        unsafe {
            libc::signal(libc::SIGINT, self.previous);
        }
    }
}

#[cfg(not(unix))]
pub fn catch() -> Catch {
    Catch {}
}
