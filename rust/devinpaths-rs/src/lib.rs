//! JS bindings for `rust/shims/devinPaths.js`: generated from the signatures in `port.rs` by rust-anything.
//! Regenerate with `rust-anything refresh` after changing them.

use napi_derive::napi;

pub mod js;
pub mod port;
pub mod wire;

#[allow(unused_imports)]
use serde_json::Value;

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".into())
}

#[allow(dead_code)]
fn run<T>(f: impl FnOnce() -> Result<T, String>) -> napi::Result<T> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(result) => result.map_err(napi::Error::from_reason),
        Err(payload) => Err(napi::Error::from_reason(format!(
            "Rust panic: {}",
            panic_message(&*payload)
        ))),
    }
}

/// `devinClient`.
#[napi(js_name = "devinClient")]
pub fn devin_client() -> napi::Result<String> {
    run(move || {
        let out = port::devin_client()?;
        crate::js::to_json(&out)
    })
}

/// `devinCliSourceCheckId`.
#[napi(js_name = "devinCliSourceCheckId")]
pub fn devin_cli_source_check_id() -> napi::Result<String> {
    run(move || {
        let out = port::devin_cli_source_check_id()?;
        crate::js::to_json(&out)
    })
}

/// `devinDesktopSourceCheckId`.
#[napi(js_name = "devinDesktopSourceCheckId")]
pub fn devin_desktop_source_check_id() -> napi::Result<String> {
    run(move || {
        let out = port::devin_desktop_source_check_id()?;
        crate::js::to_json(&out)
    })
}

/// `devinCliDbDirs`.
#[napi(js_name = "devinCliDbDirs")]
pub fn devin_cli_db_dirs(options: String) -> napi::Result<String> {
    run(move || {
        let options = crate::js::from_json(&options)?;
        let out = port::devin_cli_db_dirs(options)?;
        crate::js::to_json(&out)
    })
}

/// `devinCliDbPaths`.
#[napi(js_name = "devinCliDbPaths")]
pub fn devin_cli_db_paths(options: String) -> napi::Result<String> {
    run(move || {
        let options = crate::js::from_json(&options)?;
        let out = port::devin_cli_db_paths(options)?;
        crate::js::to_json(&out)
    })
}

/// `devinDesktopAcpDirs`.
#[napi(js_name = "devinDesktopAcpDirs")]
pub fn devin_desktop_acp_dirs(options: String) -> napi::Result<String> {
    run(move || {
        let options = crate::js::from_json(&options)?;
        let out = port::devin_desktop_acp_dirs(options)?;
        crate::js::to_json(&out)
    })
}

// ---- the binary wire ------------------------------------------------------------------------

type WireBuffers = (
    napi::bindgen_prelude::Uint8Array,
    napi::bindgen_prelude::Uint8Array,
    napi::bindgen_prelude::Uint32Array,
);

thread_local! {
    static WIRE: std::cell::RefCell<Option<WireBuffers>> = const { std::cell::RefCell::new(None) };
    static PENDING: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
    static SCRATCH: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Registers the argument, result and argument-length buffers `index.cjs` uses.
#[napi(js_name = "rustAnythingWireInit")]
pub fn rust_anything_wire_init(
    input: napi::bindgen_prelude::Uint8Array,
    output: napi::bindgen_prelude::Uint8Array,
    len: napi::bindgen_prelude::Uint32Array,
) {
    WIRE.with(|w| *w.borrow_mut() = Some((input, output, len)));
}

/// Copies a result that did not fit into the (now larger) result buffer.
#[napi(js_name = "rustAnythingWireFlush")]
pub fn rust_anything_wire_flush() -> f64 {
    let bytes = PENDING.with(|p| std::mem::take(&mut *p.borrow_mut()));
    WIRE.with(|w| {
        let mut w = w.borrow_mut();
        let Some((_, output, _)) = w.as_mut() else {
            return -1.0;
        };
        // SAFETY: the call is synchronous; JS does not touch `output` until it returns.
        let out = unsafe { output.as_mut() };
        let n = bytes.len().min(out.len());
        out[..n].copy_from_slice(&bytes[..n]);
        n as f64
    })
}

/// Reads the argument bytes (`wLen[0]` of them), runs `f`, and writes its result; a negative
/// return is the size of a result that did not fit, kept for `rustAnythingWireFlush`.
fn wire_io(
    f: impl FnOnce(&mut wire::Reader, &mut wire::Writer) -> Result<(), String>,
) -> napi::Result<f64> {
    WIRE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some((input, output, len)) = guard.as_mut() else {
            return Err(napi::Error::from_reason(
                "rust-anything: the wire buffers are not registered",
            ));
        };
        let len = (len.first().copied().unwrap_or(0) as usize).min(input.len());
        let mut w = wire::Writer(SCRATCH.with(|s| std::mem::take(&mut *s.borrow_mut())));
        w.0.clear();
        let result = run(|| f(&mut wire::Reader::new(&input[..len]), &mut w));
        let keep = |w: wire::Writer| SCRATCH.with(|s| *s.borrow_mut() = w.0);
        match result {
            // A result of another shape than the TS type: JS runs the call through JSON.
            Err(e) if e.reason.starts_with(wire::MISMATCH) => {
                keep(w);
                return Ok(f64::NAN);
            }
            Err(e) => {
                keep(w);
                let mut m = wire::Writer::default();
                m.string16(&e.reason);
                // SAFETY: the call is synchronous; JS does not touch `output` until it returns.
                let out = unsafe { output.as_mut() };
                if m.0.len() > out.len() {
                    return Err(e);
                }
                out[..m.0.len()].copy_from_slice(&m.0);
                return Ok(f64::INFINITY);
            }
            Ok(()) => {}
        }
        // SAFETY: the call is synchronous; JS does not touch `output` until it returns.
        let out = unsafe { output.as_mut() };
        let n = w.0.len();
        if n > out.len() {
            PENDING.with(|p| *p.borrow_mut() = w.0);
            return Ok(-(n as f64));
        }
        out[..n].copy_from_slice(&w.0);
        keep(w);
        Ok(n as f64)
    })
}

static S_DEVIN_CLIENT_OUT: wire::Schema = wire::Schema::Dyn;

/// `devinClient` over the binary wire.
#[napi(js_name = "devinClientWire")]
pub fn devin_client_wire() -> napi::Result<f64> {
    wire_io(|_r, w| {
        let out = &port::devin_client()?;
        wire::write_value(w, out, &S_DEVIN_CLIENT_OUT)?;
        Ok(())
    })
}

static S_DEVIN_CLI_SOURCE_CHECK_ID_OUT: wire::Schema = wire::Schema::Dyn;

/// `devinCliSourceCheckId` over the binary wire.
#[napi(js_name = "devinCliSourceCheckIdWire")]
pub fn devin_cli_source_check_id_wire() -> napi::Result<f64> {
    wire_io(|_r, w| {
        let out = &port::devin_cli_source_check_id()?;
        wire::write_value(w, out, &S_DEVIN_CLI_SOURCE_CHECK_ID_OUT)?;
        Ok(())
    })
}

static S_DEVIN_DESKTOP_SOURCE_CHECK_ID_OUT: wire::Schema = wire::Schema::Dyn;

/// `devinDesktopSourceCheckId` over the binary wire.
#[napi(js_name = "devinDesktopSourceCheckIdWire")]
pub fn devin_desktop_source_check_id_wire() -> napi::Result<f64> {
    wire_io(|_r, w| {
        let out = &port::devin_desktop_source_check_id()?;
        wire::write_value(w, out, &S_DEVIN_DESKTOP_SOURCE_CHECK_ID_OUT)?;
        Ok(())
    })
}

static S_DEVIN_CLI_DB_DIRS_0: wire::Schema = wire::Schema::Dyn;
static S_DEVIN_CLI_DB_DIRS_OUT: wire::Schema = wire::Schema::Dyn;

/// `devinCliDbDirs` over the binary wire.
#[napi(js_name = "devinCliDbDirsWire")]
pub fn devin_cli_db_dirs_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let options: serde_json::Value = wire::read_value(r, &S_DEVIN_CLI_DB_DIRS_0)?;
        let out = &port::devin_cli_db_dirs(options)?;
        wire::write_value(w, out, &S_DEVIN_CLI_DB_DIRS_OUT)?;
        Ok(())
    })
}

static S_DEVIN_CLI_DB_PATHS_0: wire::Schema = wire::Schema::Dyn;
static S_DEVIN_CLI_DB_PATHS_OUT: wire::Schema = wire::Schema::Dyn;

/// `devinCliDbPaths` over the binary wire.
#[napi(js_name = "devinCliDbPathsWire")]
pub fn devin_cli_db_paths_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let options: serde_json::Value = wire::read_value(r, &S_DEVIN_CLI_DB_PATHS_0)?;
        let out = &port::devin_cli_db_paths(options)?;
        wire::write_value(w, out, &S_DEVIN_CLI_DB_PATHS_OUT)?;
        Ok(())
    })
}

static S_DEVIN_DESKTOP_ACP_DIRS_0: wire::Schema = wire::Schema::Dyn;
static S_DEVIN_DESKTOP_ACP_DIRS_OUT: wire::Schema = wire::Schema::Dyn;

/// `devinDesktopAcpDirs` over the binary wire.
#[napi(js_name = "devinDesktopAcpDirsWire")]
pub fn devin_desktop_acp_dirs_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let options: serde_json::Value = wire::read_value(r, &S_DEVIN_DESKTOP_ACP_DIRS_0)?;
        let out = &port::devin_desktop_acp_dirs(options)?;
        wire::write_value(w, out, &S_DEVIN_DESKTOP_ACP_DIRS_OUT)?;
        Ok(())
    })
}
