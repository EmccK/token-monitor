#[cfg(test)]
pub mod testprobe {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    use std::thread::ThreadId;

    fn events() -> &'static Mutex<HashMap<ThreadId, Vec<&'static str>>> {
        static EVENTS: OnceLock<Mutex<HashMap<ThreadId, Vec<&'static str>>>> = OnceLock::new();
        EVENTS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    pub fn record(event: &'static str) {
        events()
            .lock()
            .unwrap()
            .entry(std::thread::current().id())
            .or_default()
            .push(event);
    }

    pub fn clear() {
        events()
            .lock()
            .unwrap()
            .remove(&std::thread::current().id());
        byte_events()
            .lock()
            .unwrap()
            .remove(&std::thread::current().id());
    }

    pub fn snapshot() -> Vec<&'static str> {
        events()
            .lock()
            .unwrap()
            .get(&std::thread::current().id())
            .cloned()
            .unwrap_or_default()
    }

    fn byte_events() -> &'static Mutex<HashMap<ThreadId, HashMap<&'static str, u64>>> {
        static EVENTS: OnceLock<Mutex<HashMap<ThreadId, HashMap<&'static str, u64>>>> =
            OnceLock::new();
        EVENTS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    pub fn record_bytes(event: &'static str, bytes: u64) {
        let mut events = byte_events().lock().unwrap();
        *events
            .entry(std::thread::current().id())
            .or_default()
            .entry(event)
            .or_insert(0) += bytes;
    }

    pub fn byte_count(event: &'static str) -> u64 {
        byte_events()
            .lock()
            .unwrap()
            .get(&std::thread::current().id())
            .and_then(|events| events.get(event))
            .copied()
            .unwrap_or(0)
    }
}

pub mod archivehelpers;
pub mod cancellation;
pub mod catpawcontext;
pub mod claudeactivity;
pub mod clienthealth;
pub mod codexidentity;
pub mod codexlocalexec;
pub mod codexlocalsource;
pub mod codexlocalusage;
pub mod codextranscript;
pub mod collect;
pub mod config;
pub mod continuous;
pub mod credentialstore;
pub mod cursorcache;
pub mod cursorintegration;
pub mod cursorlifecycle;
pub mod cursorsessionguard;
pub mod cursorsnapshot;
pub mod cursorsync;
pub mod cursorusageevents;
pub mod cursorusagesource;
pub mod dailyhistoryarchive;
pub mod delivery;
pub mod deviceruntime;
pub mod devicestate;
pub mod dotenv;
pub mod dshsession;
pub mod fileidentity;
pub mod hostmeta;
pub mod limitsburn;
pub mod limitsdriver;
pub mod limitsproviders;
pub mod limitsretry;
pub mod limitsruntime;
pub mod limitsscope;
pub mod nativerange;
pub mod ompreconciliation;
pub mod ordered_sink;
pub mod paths;
pub mod pid;
pub mod pricing;
pub mod processstarts;
pub mod promasessionguard;
pub mod random;
pub mod runtime;
pub mod scan;
pub mod seed;
pub mod selfsync;
pub mod sessionactivity;
pub mod sessionarchive;
pub mod sessionarchiveruntime;
pub mod sessionarchivestore;
pub mod sessionmeta;
pub mod sessionpropagation;
pub mod sessiontitles;
pub mod sources;
pub mod subprocesspriority;
pub mod syncprocess;
pub mod t3identity;
pub mod t3parents;
pub mod t3relations;
pub mod tickschedule;
pub mod titlenegotiator;
pub mod titlesync;
pub mod tokscale;
pub mod upload;
pub mod watchdelta;
pub mod watchflow;
pub mod watchhost;
pub mod watchpolicy;
pub mod watchruntime;
pub mod watchschedule;
pub mod watchsetup;
pub mod workbuddycontext;
pub mod writestability;
pub mod wslusage;
