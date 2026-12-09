//! Port of `src/shared/processStarts.js`, `src/shared/windowsProcessStarts.js`
//! and `src/shared/providers/claude/linuxProcessIdentity.js` — process-start
//! identity evidence shared by the session-activity readers.
//!
//! One collection owns a [`ProcessStartBatch`]: concurrent registry and T3
//! readers validate their pids together in JS, no result survives into the
//! next collection, so pid reuse cannot inherit a stale start time. The Rust
//! collection is sequential, so the coalescing degenerates to the per-
//! collection memo keyed `platform:pid`.
//!
//! Controlled divergence: the JS unix lane bounds the `ps` spawn with a 2000ms
//! timeout and a 128KiB stdout buffer. Both are unreachable in practice — the
//! pid set is bounded by the 256-file registry scan, so output is orders of
//! magnitude below the buffer and a local `ps` has no blocking input — and the
//! synchronous std::process lane has no deadline machinery. Everything else,
//! including error/partial-output tolerance, matches.

use std::collections::HashMap;

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn month_index(name: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let lower = name.to_ascii_lowercase();
    MONTHS
        .iter()
        .position(|month| lower.starts_with(month))
        .map(|index| index as i64 + 1)
}

/// The `lstart` column under `LC_ALL=C` has one fixed shape — `Www Mmm  D
/// HH:MM:SS YYYY` — which JS feeds to `Date.parse` with a UTC suffix, i.e. the
/// fields are interpreted as UTC. Parse exactly that shape as UTC instead of
/// routing through the lenient V8-subset parser: that parser neither accepts
/// the timezone token nor assigns these field positions correctly, which is
/// precisely why the lenient path cannot be reused here.
fn parse_lstart_utc(text: &str) -> Option<i64> {
    let fields = text.split_whitespace().collect::<Vec<_>>();
    if fields.len() != 5 {
        return None;
    }
    let month = month_index(fields[1])?;
    let day: i64 = fields[2].parse().ok()?;
    let time = fields[3].split(':').collect::<Vec<_>>();
    if time.len() != 3 {
        return None;
    }
    let hour: i64 = time[0].parse().ok()?;
    let minute: i64 = time[1].parse().ok()?;
    let second: i64 = time[2].parse().ok()?;
    let year: i64 = fields[4].parse().ok()?;
    if !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 61 {
        return None;
    }
    let days = days_from_civil(year, month, day);
    Some(days * 86_400_000 + (hour * 3600 + minute * 60 + second) * 1000)
}

/// Claude registry `procStart` shape: claude writes a UTC civil datetime
/// `YYYY-MM-DD HH:MM:SS` (optionally fractional seconds) and JS validates it
/// through `Date.parse(`${procStart} UTC`)`. The lenient V8-subset parser
/// drops the trailing timezone token and reads the fields as local time, so
/// this lane parses the fixed shape as UTC directly — the same reason the
/// lstart lane cannot reuse the lenient parser.
pub(crate) fn parse_utc_civil_ms(text: &str) -> Option<i64> {
    let fields = text.split_whitespace().collect::<Vec<_>>();
    if fields.len() != 2 {
        return None;
    }
    let date = fields[0].split('-').collect::<Vec<_>>();
    if date.len() != 3 {
        return None;
    }
    let year: i64 = date[0].parse().ok()?;
    let month: i64 = date[1].parse().ok()?;
    let day: i64 = date[2].parse().ok()?;
    if date[0].len() != 4 || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let time = fields[1].split([':', '.']).collect::<Vec<_>>();
    if time.len() < 3 {
        return None;
    }
    let hour: i64 = time[0].parse().ok()?;
    let minute: i64 = time[1].parse().ok()?;
    let second: i64 = time[2].parse().ok()?;
    if hour > 23 || minute > 59 || second > 61 {
        return None;
    }
    let millis = if time.len() == 4 {
        let fraction = time[3];
        if fraction.is_empty()
            || fraction.len() > 3
            || !fraction.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let scale = 10_i64.pow(3 - fraction.len() as u32);
        fraction.parse::<i64>().ok()? * scale
    } else {
        0
    };
    let days = days_from_civil(year, month, day);
    Some(days * 86_400_000 + (hour * 3600 + minute * 60 + second) * 1000 + millis)
}

/// JS `processStarts` unix lane (`processStarts.js`): `ps` with blank-suffixed
/// columns, C locale and UTC timezone so `lstart` parses identically
/// everywhere. Lines whose state is zombie/dead are not identity evidence;
/// stdout is parsed even when the exit status is non-zero, matching the JS
/// callback ignoring `error`.
fn process_start_times_unix(pids: &[i64]) -> HashMap<i64, i64> {
    let mut out = HashMap::new();
    if pids.is_empty() {
        return out;
    }
    let list = pids
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let Ok(result) = std::process::Command::new("ps")
        .args(["-p", &list, "-o", "pid=", "-o", "stat=", "-o", "lstart="])
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .output()
    else {
        return out;
    };
    for line in String::from_utf8_lossy(&result.stdout).lines() {
        let trimmed = line.trim();
        let Some((pid_text, rest)) = trimmed.split_once(char::is_whitespace) else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(status_end) = rest.find(char::is_whitespace) else {
            continue;
        };
        let status = &rest[..status_end];
        let date = rest[status_end..].trim_start();
        if status.starts_with(['Z', 'X', 'x']) {
            continue;
        }
        if let (Ok(pid), Some(start)) = (pid_text.parse::<i64>(), parse_lstart_utc(date)) {
            out.insert(pid, start);
        }
    }
    out
}

/// JS `readWindowsProcessStarts` (`windowsProcessStarts.js`): creation time is
/// readable after exit while another handle keeps the process object alive, so
/// only a nonsignaled process counts as still running. Inaccessible or exited
/// processes have no verified identity.
#[cfg(target_os = "windows")]
fn windows_process_starts(pids: &[i64]) -> HashMap<i64, i64> {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        WaitForSingleObject,
    };

    let mut out = HashMap::new();
    for &pid in pids {
        if pid <= 0 || pid > 0xffff_ffff {
            continue;
        }
        // SAFETY: OpenProcess/WaitForSingleObject/GetProcessTimes/CloseHandle
        // are used exactly within their documented contracts; the handle is
        // always closed.
        unsafe {
            let handle = OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                pid as u32,
            );
            if handle.is_null() {
                continue;
            }
            let mut created = FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            };
            let mut ignored = FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            };
            let mut ignored2 = FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            };
            let mut ignored3 = FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            };
            let times_ok = GetProcessTimes(
                handle,
                &mut created,
                &mut ignored,
                &mut ignored2,
                &mut ignored3,
            );
            if times_ok != 0 && WaitForSingleObject(handle, 0) == WAIT_TIMEOUT {
                let ticks = ((created.dwHighDateTime as u64) << 32) | created.dwLowDateTime as u64;
                // FILETIME is 100ns since 1601; match Date.parse's Unix ms.
                let time = (ticks as i128 - 116_444_736_000_000_000i128) / 10_000i128;
                if time > 0 && time <= i64::MAX as i128 {
                    out.insert(pid, time as i64);
                }
            }
            CloseHandle(handle);
        }
    }
    out
}

#[cfg(not(target_os = "windows"))]
fn windows_process_starts(_pids: &[i64]) -> HashMap<i64, i64> {
    HashMap::new()
}

/// The JS `process.platform` spelling of the host OS.
pub(crate) fn host_platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}

/// JS `processStarts(pids, platform)` dispatch: win32 reads creation times
/// through the kernel handle, darwin/linux shell out to `ps`, everything else
/// has no lane.
pub(crate) fn process_starts_for_platform(pids: &[i64], platform: &str) -> HashMap<i64, i64> {
    if pids.is_empty() {
        return HashMap::new();
    }
    match platform {
        "win32" => windows_process_starts(pids),
        "darwin" | "linux" => process_start_times_unix(pids),
        _ => HashMap::new(),
    }
}

/// JS `createProcessStartBatch` (`processStarts.js`): within one collection a
/// pid's verified start is read at most once per platform; misses are memoized
/// too, exactly like the JS memo storing `undefined` for them.
#[derive(Default)]
pub(crate) struct ProcessStartBatch {
    observed: HashMap<(String, i64), Option<i64>>,
}

impl ProcessStartBatch {
    pub(crate) fn starts(&mut self, pids: &[i64], platform: &str) -> HashMap<i64, i64> {
        if pids.is_empty() {
            return HashMap::new();
        }
        let missing = pids
            .iter()
            .copied()
            .filter(|pid| !self.observed.contains_key(&(platform.to_string(), *pid)))
            .collect::<Vec<_>>();
        if !missing.is_empty() {
            let fresh = process_starts_for_platform(&missing, platform);
            for pid in missing {
                self.observed
                    .insert((platform.to_string(), pid), fresh.get(&pid).copied());
            }
        }
        pids.iter()
            .copied()
            .filter_map(|pid| {
                self.observed
                    .get(&(platform.to_string(), pid))
                    .copied()
                    .flatten()
                    .map(|start| (pid, start))
            })
            .collect()
    }
}

// --- linuxProcessIdentity.js ---

/// JS `readLinuxPidDomain`: the pid namespace only means anything together
/// with the machine it belongs to.
pub(crate) fn read_linux_pid_domain(proc_root: &str, machine_id_file: &str) -> Option<String> {
    let machine_id = std::fs::read_to_string(machine_id_file)
        .ok()?
        .trim()
        .to_string();
    let pid_namespace = std::fs::read_link(format!("{proc_root}/self/ns/pid"))
        .ok()?
        .to_string_lossy()
        .into_owned();
    if machine_id.is_empty() || pid_namespace.is_empty() {
        return None;
    }
    Some(format!("linux:{machine_id}:{pid_namespace}"))
}

/// JS `parseLinuxStartTicks`: comm is parenthesized but may itself contain
/// spaces or closing parentheses, so the fields start after the last ')'.
pub(crate) fn parse_linux_start_ticks(stat: &str) -> Option<String> {
    let command_end = stat.rfind(')')?;
    let fields = stat[command_end + 1..]
        .split_whitespace()
        .collect::<Vec<_>>();
    if matches!(fields.first().copied(), Some("Z" | "X" | "x")) {
        return None;
    }
    // /proc/<pid>/stat field 22; fields[0] is field 3.
    let ticks = fields.get(19)?;
    if ticks.bytes().all(|byte| byte.is_ascii_digit()) && !ticks.is_empty() {
        Some((*ticks).to_string())
    } else {
        None
    }
}

/// JS `readLinuxProcessStarts`: missing and unreadable proc entries are not
/// identity evidence. Ticks stay decimal strings — comparing them as integers
/// is the registry record's job.
pub(crate) fn read_linux_process_starts(pids: &[i64], proc_root: &str) -> HashMap<i64, String> {
    let mut out = HashMap::new();
    for &pid in pids {
        if let Ok(stat) = std::fs::read_to_string(format!("{proc_root}/{pid}/stat"))
            && let Some(ticks) = parse_linux_start_ticks(&stat)
        {
            out.insert(pid, ticks);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stat_with_state_and_ticks(state: &str, ticks: &str) -> String {
        // fields[0] after the comm parenthesis is stat field 3 (state); the
        // start time is field 22, i.e. index 19 of that slice.
        let fields = (0..21)
            .map(|index| {
                if index == 0 {
                    state
                } else if index == 19 {
                    ticks
                } else {
                    "1"
                }
            })
            .collect::<Vec<_>>()
            .join(" ");
        format!("1234 (weird ) comm) {fields}")
    }

    #[test]
    fn parse_linux_start_ticks_handles_parenthesized_comm_and_zombies() {
        assert_eq!(
            parse_linux_start_ticks(&stat_with_state_and_ticks("S", "998877")).as_deref(),
            Some("998877")
        );
        assert_eq!(
            parse_linux_start_ticks(&stat_with_state_and_ticks("Z", "998877")),
            None
        );
        assert_eq!(parse_linux_start_ticks("no parenthesis"), None);
        assert_eq!(
            parse_linux_start_ticks(&stat_with_state_and_ticks("S", "12x")),
            None
        );
    }

    #[test]
    fn batch_memoizes_within_collection_and_dedupes_pids() {
        let mut batch = ProcessStartBatch::default();
        // Unknown platform has no lane: results stay empty and misses memoize.
        assert!(batch.starts(&[1, 2, 3], "freebsd").is_empty());
        assert!(batch.observed.contains_key(&(String::from("freebsd"), 1)));
        assert!(batch.starts(&[], "darwin").is_empty());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn linux_process_starts_reads_proc_stat_ticks() {
        let root = std::env::temp_dir().join(format!("procstarts-test-{}", std::process::id()));
        std::fs::create_dir_all(root.join("4242")).unwrap();
        std::fs::write(
            root.join("4242/stat"),
            stat_with_state_and_ticks("S", "111222"),
        )
        .unwrap();
        let starts = read_linux_process_starts(&[4242, 9999], root.to_str().unwrap());
        assert_eq!(starts.get(&4242).map(String::as_str), Some("111222"));
        assert!(!starts.contains_key(&9999));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn lstart_parser_reads_c_locale_shape_as_utc() {
        assert_eq!(
            parse_lstart_utc("Wed Dec  9 15:54:33 2026"),
            Some(1796831673000)
        );
        assert_eq!(
            parse_lstart_utc("Tue Nov 17 22:44:42 2026"),
            Some(1794955482000)
        );
        assert_eq!(parse_lstart_utc("not a date"), None);
        assert_eq!(parse_lstart_utc("Wed Dec 9 15:54 2026"), None);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn unix_ps_lane_reads_current_process_start() {
        let pid = i64::from(std::process::id());
        let starts = process_start_times_unix(&[pid]);
        let start = starts.get(&pid).copied().unwrap_or(0);
        let now = crate::runtime::now_ms();
        assert!(start > 0 && start <= now, "current process start in range");
    }

    #[test]
    fn utc_civil_parser_reads_registry_proc_start_shape() {
        // 2026-12-09 08:48:48 UTC — the exact instant the ps lstart lane reports
        // for the same process, so validation differences are pure clock drift.
        assert_eq!(
            parse_utc_civil_ms("2026-12-09 08:48:48"),
            Some(1_796_806_128_000)
        );
        assert_eq!(
            parse_utc_civil_ms("2026-12-09 08:48:48.250"),
            Some(1_796_806_128_250)
        );
        assert_eq!(parse_utc_civil_ms("not a date"), None);
        assert_eq!(parse_utc_civil_ms("2026-12-09"), None);
    }
}
