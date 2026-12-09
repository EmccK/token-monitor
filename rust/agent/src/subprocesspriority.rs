//! Port of `src/shared/subprocessPriority.js`: on Windows a scan child is
//! lowered to below-normal priority right after spawn, then restored to its
//! starting priority after 10s so anti-starvation boosts cannot keep it past
//! the command timeout under sustained load. POSIX is untouched: an
//! unprivileged process cannot restore a lowered nice value.
//!
//! The get/set mapping mirrors libuv `uv_os_getpriority`/`uv_os_setpriority`
//! exactly, because Node's `os.getPriority`/`os.setPriority` are thin bindings
//! over them.

/// `os.constants.priority.PRIORITY_BELOW_NORMAL`.
pub const PRIORITY_BELOW_NORMAL: i32 = 10;
pub const RESTORE_PRIORITY_AFTER_MS: u64 = 10_000;

// libuv uv_priority constants (only the ones the mappings reference).
const UV_PRIORITY_HIGHEST: i32 = -20;
const UV_PRIORITY_HIGH: i32 = -15;
const UV_PRIORITY_ABOVE_NORMAL: i32 = -7;
const UV_PRIORITY_NORMAL: i32 = 0;
const UV_PRIORITY_LOW: i32 = 19;

// Windows priority classes.
const REALTIME_PRIORITY_CLASS: u32 = 0x0000_0100;
const HIGH_PRIORITY_CLASS: u32 = 0x0000_0080;
const ABOVE_NORMAL_PRIORITY_CLASS: u32 = 0x0000_8000;
const NORMAL_PRIORITY_CLASS: u32 = 0x0000_0020;
const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
const IDLE_PRIORITY_CLASS: u32 = 0x0000_0040;

/// libuv `uv_os_getpriority` Windows class → nice value mapping. IDLE and any
/// unknown class map to `UV_PRIORITY_LOW`, matching libuv's else branch.
pub fn class_to_priority(class: u32) -> i32 {
    if class == REALTIME_PRIORITY_CLASS {
        UV_PRIORITY_HIGHEST
    } else if class == HIGH_PRIORITY_CLASS {
        UV_PRIORITY_HIGH
    } else if class == ABOVE_NORMAL_PRIORITY_CLASS {
        UV_PRIORITY_ABOVE_NORMAL
    } else if class == NORMAL_PRIORITY_CLASS {
        UV_PRIORITY_NORMAL
    } else if class == BELOW_NORMAL_PRIORITY_CLASS {
        PRIORITY_BELOW_NORMAL
    } else {
        UV_PRIORITY_LOW
    }
}

/// libuv `uv_os_setpriority` nice value → Windows class mapping. Values outside
/// `[UV_PRIORITY_HIGHEST, UV_PRIORITY_LOW]` are libuv `UV_EINVAL`; callers here
/// never produce them (the restore replays a value read through the inverse
/// mapping), so the function still returns a class rather than an error.
pub fn priority_to_class(priority: i32) -> u32 {
    if priority < UV_PRIORITY_HIGH {
        REALTIME_PRIORITY_CLASS
    } else if priority < UV_PRIORITY_ABOVE_NORMAL {
        HIGH_PRIORITY_CLASS
    } else if priority < UV_PRIORITY_NORMAL {
        ABOVE_NORMAL_PRIORITY_CLASS
    } else if priority < PRIORITY_BELOW_NORMAL {
        NORMAL_PRIORITY_CLASS
    } else if priority < UV_PRIORITY_LOW {
        BELOW_NORMAL_PRIORITY_CLASS
    } else {
        IDLE_PRIORITY_CLASS
    }
}

/// The pure decision inside `lowerSubprocessPriority`, with the OS reads
/// injected: returns `Some(initial)` when the child must be lowered and later
/// restored to `initial`, `None` when it is left alone. A pid that is not a
/// positive integer, a priority read failure, or a child already at or below
/// below-normal all leave the child untouched.
pub fn lower_decision(platform: &str, pid: u32, initial_priority: Option<i32>) -> Option<i32> {
    if platform != "win32" {
        return None;
    }
    if pid == 0 {
        return None;
    }
    let initial = initial_priority?;
    if initial >= PRIORITY_BELOW_NORMAL {
        return None;
    }
    Some(initial)
}

#[cfg(windows)]
mod imp {
    use super::{class_to_priority, priority_to_class};
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        GetPriorityClass, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION,
        SetPriorityClass,
    };

    pub fn get_priority(pid: u32) -> Option<i32> {
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return None;
            }
            let class = GetPriorityClass(handle);
            CloseHandle(handle);
            if class == 0 {
                None
            } else {
                Some(class_to_priority(class))
            }
        }
    }

    pub fn set_priority(pid: u32, priority: i32) -> bool {
        unsafe {
            let handle = OpenProcess(PROCESS_SET_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            let ok = SetPriorityClass(handle, priority_to_class(priority));
            CloseHandle(handle);
            ok != 0
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn get_priority(_pid: u32) -> Option<i32> {
        None
    }

    pub fn set_priority(_pid: u32, _priority: i32) -> bool {
        false
    }
}

/// `lowerSubprocessPriority(child)`: best effort everywhere. Returns the
/// initial priority when the child was lowered and must be restored after
/// `RESTORE_PRIORITY_AFTER_MS`; the caller owns the restore schedule because
/// only it knows when the child exits.
pub fn lower_subprocess_priority(platform: &str, pid: u32) -> Option<i32> {
    let initial = lower_decision(platform, pid, imp::get_priority(pid))?;
    if !imp::set_priority(pid, PRIORITY_BELOW_NORMAL) {
        return None;
    }
    Some(initial)
}

fn restore_priority(pid: u32, priority: i32) {
    imp::set_priority(pid, priority);
}

/// Cancels the scheduled restore when dropped: the child has been reaped by
/// then on every exit path, and restoring a dead pid could hit an innocent
/// process that reused it — the reason Node clears the timer on `exit`.
pub struct RestoreGuard {
    cancel: crate::cancellation::CancellationToken,
}

impl Drop for RestoreGuard {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// `lowerSubprocessPriority` with its restore schedule. Returns a guard the
/// caller drops once the child is reaped; `None` when the child was left
/// alone, which is always the case off Windows.
pub fn lower_with_restore(platform: &str, pid: u32) -> Option<RestoreGuard> {
    let initial = lower_subprocess_priority(platform, pid)?;
    let cancel = crate::cancellation::CancellationToken::default();
    let cancel_in_task = cancel.clone();
    tokio::spawn(async move {
        tokio::select! {
            () = tokio::time::sleep(std::time::Duration::from_millis(RESTORE_PRIORITY_AFTER_MS)) => {
                restore_priority(pid, initial);
            }
            () = cancel_in_task.cancelled() => {}
        }
    });
    Some(RestoreGuard { cancel })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posix_is_never_touched() {
        for platform in ["darwin", "linux", "freebsd"] {
            assert_eq!(lower_decision(platform, 42, Some(0)), None);
            assert_eq!(lower_subprocess_priority(platform, 42), None);
        }
    }

    #[test]
    fn windows_lowers_only_children_above_below_normal() {
        // initial NORMAL (0) is lowered, restoring to 0.
        assert_eq!(lower_decision("win32", 42, Some(0)), Some(0));
        assert_eq!(lower_decision("win32", 42, Some(-7)), Some(-7));
        // already at or below below-normal: left alone, never raised.
        assert_eq!(lower_decision("win32", 42, Some(10)), None);
        assert_eq!(lower_decision("win32", 42, Some(19)), None);
        // read failure or missing pid: untouched.
        assert_eq!(lower_decision("win32", 42, None), None);
        assert_eq!(lower_decision("win32", 0, Some(0)), None);
    }

    #[test]
    fn libuv_class_mappings_round_trip() {
        // The exact libuv tables: a value read through get must restore to the
        // same Windows class when set back.
        for (class, priority) in [
            (REALTIME_PRIORITY_CLASS, -20),
            (HIGH_PRIORITY_CLASS, -15),
            (ABOVE_NORMAL_PRIORITY_CLASS, -7),
            (NORMAL_PRIORITY_CLASS, 0),
            (BELOW_NORMAL_PRIORITY_CLASS, 10),
            (IDLE_PRIORITY_CLASS, 19),
        ] {
            assert_eq!(class_to_priority(class), priority);
            assert_eq!(priority_to_class(priority), class);
        }
        // Unknown classes fall to LOW like libuv's else branch.
        assert_eq!(class_to_priority(0xdead), 19);
        // libuv ranges: -16..-20 are realtime, -8..-14 high, and so on.
        assert_eq!(priority_to_class(-20), REALTIME_PRIORITY_CLASS);
        assert_eq!(priority_to_class(-16), REALTIME_PRIORITY_CLASS);
        assert_eq!(priority_to_class(-14), HIGH_PRIORITY_CLASS);
        assert_eq!(priority_to_class(-1), ABOVE_NORMAL_PRIORITY_CLASS);
        assert_eq!(priority_to_class(9), NORMAL_PRIORITY_CLASS);
        assert_eq!(priority_to_class(18), BELOW_NORMAL_PRIORITY_CLASS);
        assert_eq!(priority_to_class(19), IDLE_PRIORITY_CLASS);
    }
}
