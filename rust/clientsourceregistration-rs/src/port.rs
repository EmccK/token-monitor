//! The Rust port of `rust/shims/clientSourceRegistration.js` (`src/shared/clientSourceRegistration.js`).

#![forbid(unsafe_code)]

use serde_json::Value;

const DATA: &str = r####"{"app":["Library/Application Support/Claude","AppData/Roaming/Claude",".config/Claude"],"markers":[{"marker":".claude/projects","client":"claude"},{"marker":".claude/transcripts","client":"claude"},{"marker":".codex/sessions","client":"codex"},{"marker":".local/share/opencode","client":"opencode"},{"marker":".openclaw/agents","client":"openclaw"},{"marker":".clawdbot/agents","client":"openclaw"},{"marker":".moltbot/agents","client":"openclaw"},{"marker":".moldbot/agents","client":"openclaw"},{"marker":".local/share/goose/sessions/sessions.db","client":"goose"},{"marker":".local/share/Block/goose/sessions/sessions.db","client":"goose"},{"marker":".hermes","client":"hermes"},{"marker":".kimi/sessions","client":"kimi"},{"marker":".kimi-code/sessions","client":"kimi"},{"marker":".qwen/projects","client":"qwen","hostCheckId":"qwen-projects"},{"marker":".grok/sessions","client":"grok"},{"marker":".copilot/otel","client":"copilot"},{"marker":".copilot/session-state","client":"copilot"},{"marker":".gemini/antigravity-cli/conversations","client":"antigravity"},{"marker":".gemini/antigravity/conversations","client":"antigravity"},{"marker":".gemini/tmp","client":"gemini"},{"marker":".config/Code/User/globalStorage/saoudrizwan.claude-dev/tasks","client":"cline"},{"marker":".vscode-server/data/User/globalStorage/saoudrizwan.claude-dev/tasks","client":"cline"},{"marker":".local/share/amp/threads","client":"amp"},{"marker":".config/tokscale/amp-cache/threads","client":"amp"},{"marker":".pi/agent/sessions","client":"pi","hostCheckId":"pi-sessions"},{"marker":".omp/agent/sessions","client":"omp","hostCheckId":"omp-sessions"},{"marker":".omo/agent/projects","client":"senpi"},{"marker":".omo/memory","client":"senpi","hostCheckId":"senpi-omo-memory"},{"marker":".config/Code/User/globalStorage/emptyWindowChatSessions","client":"copilot"},{"marker":".omo/agent/sessions","client":"senpi","hostCheckId":"senpi-omo-sessions"},{"marker":".senpi/agent/sessions","client":"senpi","hostCheckId":"senpi-sessions"},{"marker":".omo/senpi-task","client":"senpi","hostCheckId":"senpi-task-children"},{"marker":".local/share/zed/threads/threads.db","client":"zed"},{"marker":".local/share/kilo/kilo.db","client":"kilo"},{"marker":".config/Code/User/globalStorage/kilocode.kilo-code/tasks","client":"kilo"},{"marker":"Library/Application Support/Code/User/globalStorage/kilocode.kilo-code/tasks","client":"kilo"},{"marker":"AppData/Roaming/Code/User/globalStorage/kilocode.kilo-code/tasks","client":"kilo"},{"marker":".vscode-server/data/User/globalStorage/kilocode.kilo-code/tasks","client":"kilo"},{"marker":".commandcode/projects","client":"commandcode","hostCheckId":"commandcode-projects"},{"marker":".dsh/sessions","client":"dsh"},{"marker":".factory/sessions","client":"droid","hostCheckId":"droid-sessions"},{"marker":".local/share/mimocode/mimocode.db","client":"mimo"},{"marker":".local/share/muse/sessions","client":"muse"},{"marker":".zcode/projects","client":"zcode"},{"marker":".zcode/cli/db","client":"zcode"},{"marker":".kiro/sessions","client":"kiro"},{"marker":".local/share/kiro-cli/data.sqlite3","client":"kiro"},{"marker":".config/Kiro/User/globalStorage/kiro.kiroagent","client":"kiro"},{"marker":".config/kiro/User/globalStorage/kiro.kiroagent","client":"kiro"},{"marker":".codebuddy/projects","client":"codebuddy"},{"marker":".workbuddy","client":"workbuddy"},{"marker":".workbuddy-ai","client":"workbuddy"},{"marker":".proma/agent-sessions","client":"proma"},{"marker":".proma/sdk-config/sessions","client":"proma"},{"marker":".proma/sdk-config/projects","client":"proma"},{"marker":".proma-dev/agent-sessions","client":"proma"},{"marker":".proma-dev/sdk-config/sessions","client":"proma"},{"marker":".proma-dev/sdk-config/projects","client":"proma"},{"marker":".lmstudio/server-logs","client":"lmstudio"},{"marker":".unsloth/studio/studio.db","client":"unsloth"},{"marker":".local/share/devin/cli/sessions.db","client":"devin"},{"marker":"AppData/Roaming/devin/cli/sessions.db","client":"devin"},{"marker":".config/Devin/User/acp-events","client":"devin"},{"marker":".config/devin/User/acp-events","client":"devin"},{"marker":"AppData/Roaming/Devin/User/acp-events","client":"devin"},{"marker":"Library/Application Support/Devin/User/acp-events","client":"devin"},{"marker":".fx/sessions","client":"fx","hostCheckId":"fx-sessions"},{"marker":".minimax/v2/sessions","client":"mcode"},{"marker":".mavis/v2/sessions","client":"mcode"},{"marker":".vibe/logs/session","client":"mistral"},{"marker":".prime/agent/sessions","client":"prime-agent"},{"marker":".prime/agent/session-artifacts","client":"prime-agent"},{"marker":".qoder/projects","client":"qoder"},{"marker":".qoder-cn/projects","client":"qodercn"},{"marker":".jcode/sessions","client":"jcode"},{"marker":".junie/sessions","client":"junie","hostCheckId":"junie-sessions"},{"marker":".opencodereview/sessions","client":"opencodereview","hostCheckId":"opencodereview-sessions"},{"marker":"Library/Application Support/Claude/local-agent-mode-sessions","client":"claude","hostCheckId":"claude-desktop-transcripts"},{"marker":"Library/Application Support/Claude/claude-code-sessions","client":"claude","hostCheckId":"claude-desktop-transcripts"},{"marker":"Library/Application Support/Claude/IndexedDB/https_claude.ai_0.indexeddb.leveldb","client":"claude","hostCheckId":"claude-desktop-cache"},{"marker":"Library/Application Support/Claude/IndexedDB/https_claude.ai_0.indexeddb.blob","client":"claude","hostCheckId":"claude-desktop-cache"},{"marker":"AppData/Roaming/Claude/local-agent-mode-sessions","client":"claude","hostCheckId":"claude-desktop-transcripts"},{"marker":"AppData/Roaming/Claude/claude-code-sessions","client":"claude","hostCheckId":"claude-desktop-transcripts"},{"marker":"AppData/Roaming/Claude/IndexedDB/https_claude.ai_0.indexeddb.leveldb","client":"claude","hostCheckId":"claude-desktop-cache"},{"marker":"AppData/Roaming/Claude/IndexedDB/https_claude.ai_0.indexeddb.blob","client":"claude","hostCheckId":"claude-desktop-cache"},{"marker":".config/Claude/local-agent-mode-sessions","client":"claude","hostCheckId":"claude-desktop-transcripts"},{"marker":".config/Claude/claude-code-sessions","client":"claude","hostCheckId":"claude-desktop-transcripts"},{"marker":".config/Claude/IndexedDB/https_claude.ai_0.indexeddb.leveldb","client":"claude","hostCheckId":"claude-desktop-cache"},{"marker":".config/Claude/IndexedDB/https_claude.ai_0.indexeddb.blob","client":"claude","hostCheckId":"claude-desktop-cache"}],"wsl":[".claude/projects",".claude/transcripts",".codex/sessions",".local/share/opencode",".openclaw/agents",".clawdbot/agents",".moltbot/agents",".moldbot/agents",".local/share/goose/sessions/sessions.db",".local/share/Block/goose/sessions/sessions.db",".hermes",".kimi/sessions",".kimi-code/sessions",".qwen/projects",".grok/sessions",".copilot/otel",".copilot/session-state",".gemini/antigravity-cli/conversations",".gemini/antigravity/conversations",".gemini/tmp",".config/Code/User/globalStorage/saoudrizwan.claude-dev/tasks",".vscode-server/data/User/globalStorage/saoudrizwan.claude-dev/tasks",".local/share/amp/threads",".config/tokscale/amp-cache/threads",".pi/agent/sessions",".omp/agent/sessions",".omo/agent/projects",".omo/memory",".config/Code/User/globalStorage/emptyWindowChatSessions",".omo/agent/sessions",".senpi/agent/sessions",".omo/senpi-task",".local/share/zed/threads/threads.db",".local/share/kilo/kilo.db",".config/Code/User/globalStorage/kilocode.kilo-code/tasks","Library/Application Support/Code/User/globalStorage/kilocode.kilo-code/tasks","AppData/Roaming/Code/User/globalStorage/kilocode.kilo-code/tasks",".vscode-server/data/User/globalStorage/kilocode.kilo-code/tasks",".commandcode/projects",".dsh/sessions",".factory/sessions",".local/share/mimocode/mimocode.db",".local/share/muse/sessions",".zcode/projects",".zcode/cli/db",".kiro/sessions",".local/share/kiro-cli/data.sqlite3",".config/Kiro/User/globalStorage/kiro.kiroagent",".config/kiro/User/globalStorage/kiro.kiroagent",".codebuddy/projects",".workbuddy",".workbuddy-ai",".proma/agent-sessions",".proma/sdk-config/sessions",".proma/sdk-config/projects",".proma-dev/agent-sessions",".proma-dev/sdk-config/sessions",".proma-dev/sdk-config/projects",".lmstudio/server-logs",".unsloth/studio/studio.db",".local/share/devin/cli/sessions.db","AppData/Roaming/devin/cli/sessions.db",".config/Devin/User/acp-events",".config/devin/User/acp-events","AppData/Roaming/Devin/User/acp-events","Library/Application Support/Devin/User/acp-events",".fx/sessions",".minimax/v2/sessions",".mavis/v2/sessions",".vibe/logs/session",".prime/agent/sessions",".prime/agent/session-artifacts",".qoder/projects",".qoder-cn/projects",".jcode/sessions",".junie/sessions",".opencodereview/sessions","Library/Application Support/Claude/local-agent-mode-sessions","Library/Application Support/Claude/claude-code-sessions","Library/Application Support/Claude/IndexedDB/https_claude.ai_0.indexeddb.leveldb","Library/Application Support/Claude/IndexedDB/https_claude.ai_0.indexeddb.blob","AppData/Roaming/Claude/local-agent-mode-sessions","AppData/Roaming/Claude/claude-code-sessions","AppData/Roaming/Claude/IndexedDB/https_claude.ai_0.indexeddb.leveldb","AppData/Roaming/Claude/IndexedDB/https_claude.ai_0.indexeddb.blob",".config/Claude/local-agent-mode-sessions",".config/Claude/claude-code-sessions",".config/Claude/IndexedDB/https_claude.ai_0.indexeddb.leveldb",".config/Claude/IndexedDB/https_claude.ai_0.indexeddb.blob"],"clients":{".claude/projects":"claude",".claude/transcripts":"claude",".codex/sessions":"codex",".local/share/opencode":"opencode",".openclaw/agents":"openclaw",".clawdbot/agents":"openclaw",".moltbot/agents":"openclaw",".moldbot/agents":"openclaw",".local/share/goose/sessions/sessions.db":"goose",".local/share/Block/goose/sessions/sessions.db":"goose",".hermes":"hermes",".kimi/sessions":"kimi",".kimi-code/sessions":"kimi",".qwen/projects":"qwen",".grok/sessions":"grok",".copilot/otel":"copilot",".copilot/session-state":"copilot",".gemini/antigravity-cli/conversations":"antigravity",".gemini/antigravity/conversations":"antigravity",".gemini/tmp":"gemini",".config/Code/User/globalStorage/saoudrizwan.claude-dev/tasks":"cline",".vscode-server/data/User/globalStorage/saoudrizwan.claude-dev/tasks":"cline",".local/share/amp/threads":"amp",".config/tokscale/amp-cache/threads":"amp",".pi/agent/sessions":"pi",".omp/agent/sessions":"omp",".omo/agent/projects":"senpi",".omo/memory":"senpi",".config/Code/User/globalStorage/emptyWindowChatSessions":"copilot",".omo/agent/sessions":"senpi",".senpi/agent/sessions":"senpi",".omo/senpi-task":"senpi",".local/share/zed/threads/threads.db":"zed",".local/share/kilo/kilo.db":"kilo",".config/Code/User/globalStorage/kilocode.kilo-code/tasks":"kilo","Library/Application Support/Code/User/globalStorage/kilocode.kilo-code/tasks":"kilo","AppData/Roaming/Code/User/globalStorage/kilocode.kilo-code/tasks":"kilo",".vscode-server/data/User/globalStorage/kilocode.kilo-code/tasks":"kilo",".commandcode/projects":"commandcode",".dsh/sessions":"dsh",".factory/sessions":"droid",".local/share/mimocode/mimocode.db":"mimo",".local/share/muse/sessions":"muse",".zcode/projects":"zcode",".zcode/cli/db":"zcode",".kiro/sessions":"kiro",".local/share/kiro-cli/data.sqlite3":"kiro",".config/Kiro/User/globalStorage/kiro.kiroagent":"kiro",".config/kiro/User/globalStorage/kiro.kiroagent":"kiro",".codebuddy/projects":"codebuddy",".workbuddy":"workbuddy",".workbuddy-ai":"workbuddy",".proma/agent-sessions":"proma",".proma/sdk-config/sessions":"proma",".proma/sdk-config/projects":"proma",".proma-dev/agent-sessions":"proma",".proma-dev/sdk-config/sessions":"proma",".proma-dev/sdk-config/projects":"proma",".lmstudio/server-logs":"lmstudio",".unsloth/studio/studio.db":"unsloth",".local/share/devin/cli/sessions.db":"devin","AppData/Roaming/devin/cli/sessions.db":"devin",".config/Devin/User/acp-events":"devin",".config/devin/User/acp-events":"devin","AppData/Roaming/Devin/User/acp-events":"devin","Library/Application Support/Devin/User/acp-events":"devin",".fx/sessions":"fx",".minimax/v2/sessions":"mcode",".mavis/v2/sessions":"mcode",".vibe/logs/session":"mistral",".prime/agent/sessions":"prime-agent",".prime/agent/session-artifacts":"prime-agent",".qoder/projects":"qoder",".qoder-cn/projects":"qodercn",".jcode/sessions":"jcode",".junie/sessions":"junie",".opencodereview/sessions":"opencodereview","Library/Application Support/Claude/local-agent-mode-sessions":"claude","Library/Application Support/Claude/claude-code-sessions":"claude","Library/Application Support/Claude/IndexedDB/https_claude.ai_0.indexeddb.leveldb":"claude","Library/Application Support/Claude/IndexedDB/https_claude.ai_0.indexeddb.blob":"claude","AppData/Roaming/Claude/local-agent-mode-sessions":"claude","AppData/Roaming/Claude/claude-code-sessions":"claude","AppData/Roaming/Claude/IndexedDB/https_claude.ai_0.indexeddb.leveldb":"claude","AppData/Roaming/Claude/IndexedDB/https_claude.ai_0.indexeddb.blob":"claude",".config/Claude/local-agent-mode-sessions":"claude",".config/Claude/claude-code-sessions":"claude",".config/Claude/IndexedDB/https_claude.ai_0.indexeddb.leveldb":"claude",".config/Claude/IndexedDB/https_claude.ai_0.indexeddb.blob":"claude"}}"####;

fn data() -> Value {
    serde_json::from_str(DATA).expect("embedded client source registration must be valid JSON")
}

fn normalize(path: &str) -> String {
    if path.is_empty() {
        return String::from(".");
    }
    let absolute = path.starts_with('/');
    let trailing = path.ends_with('/');
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|last| *last != "..") {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            _ => parts.push(part),
        }
    }
    if parts.is_empty() {
        if absolute {
            return String::from("/");
        }
        return String::from(if trailing { "./" } else { "." });
    }
    let mut out = if absolute {
        String::from("/")
    } else {
        String::new()
    };
    out.push_str(&parts.join("/"));
    if trailing && out != "/" {
        out.push('/');
    }
    out
}

fn join(parts: &[String]) -> String {
    let parts: Vec<&str> = parts
        .iter()
        .map(String::as_str)
        .filter(|part| !part.is_empty())
        .collect();
    if parts.is_empty() {
        return String::from(".");
    }
    normalize(&parts.join("/"))
}

fn path_error(value: &Value) -> String {
    // recorded-literal: Node path type error texts are the behavioral contract.
    match value {
        Value::Null => String::from("The \"path\" argument must be of type string. Received null"),
        Value::Bool(b) => {
            format!("The \"path\" argument must be of type string. Received type boolean ({b})")
        }
        Value::Number(n) => {
            format!("The \"path\" argument must be of type string. Received type number ({n})")
        }
        Value::Array(_) => String::from(
            "The \"path\" argument must be of type string. Received an instance of Array",
        ),
        Value::Object(o) if o.len() == 1 && o.contains_key("$undefined") => {
            String::from("The \"path\" argument must be of type string. Received undefined")
        }
        Value::Object(_) => String::from(
            "The \"path\" argument must be of type string. Received an instance of Object",
        ),
        Value::String(_) => unreachable!(),
    }
}

/// Port of `claudeDesktopAppRoots` (`rust/shims/clientSourceRegistration.js:3`).
pub fn claude_desktop_app_roots() -> Result<serde_json::Value, String> {
    Ok(data().get("app").cloned().unwrap_or(Value::Null))
}

/// Port of `sourceMarkers` (`rust/shims/clientSourceRegistration.js:4`).
pub fn source_markers() -> Result<serde_json::Value, String> {
    Ok(data().get("markers").cloned().unwrap_or(Value::Null))
}

/// Port of `wslDataMarkers` (`rust/shims/clientSourceRegistration.js:5`).
pub fn wsl_data_markers() -> Result<serde_json::Value, String> {
    Ok(data().get("wsl").cloned().unwrap_or(Value::Null))
}

/// Port of `markerClients` (`rust/shims/clientSourceRegistration.js:6`).
pub fn marker_clients() -> Result<serde_json::Value, String> {
    Ok(data().get("clients").cloned().unwrap_or(Value::Null))
}

/// Port of `simpleHostSourceRoots` (`rust/shims/clientSourceRegistration.js:7`).
pub fn simple_host_source_roots(
    client: serde_json::Value,
    home: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let client = client.as_str().unwrap_or("");
    let mut out = Vec::new();
    if let Some(entries) = data().get("markers").and_then(Value::as_array) {
        for entry in entries {
            if entry.get("client").and_then(Value::as_str) != Some(client) {
                continue;
            }
            let Some(id) = entry.get("hostCheckId").and_then(Value::as_str) else {
                continue;
            };
            let Value::String(home) = &home else {
                return Err(path_error(&home));
            };
            let marker = entry.get("marker").and_then(Value::as_str).unwrap_or("");
            let mut parts = vec![home.clone()];
            parts.extend(marker.split('/').map(String::from));
            out.push(Value::Array(vec![
                Value::String(String::from(id)),
                Value::String(join(&parts)),
            ]));
        }
    }
    Ok(Value::Array(out))
}
