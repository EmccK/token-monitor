fn main() {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../package.json");
    let version = std::fs::read_to_string(manifest)
        .ok()
        .and_then(|text| {
            let marker = "\"version\"";
            let start = text.find(marker)? + marker.len();
            let rest = text.get(start..)?;
            let colon = rest.find(':')?;
            let rest = rest.get(colon + 1..)?.trim_start();
            let quoted = rest.strip_prefix('"')?;
            let end = quoted.find('"')?;
            Some(quoted[..end].to_string())
        })
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
    println!("cargo:rustc-env=TOKEN_MONITOR_APP_VERSION={version}");
    println!("cargo:rerun-if-changed=../../package.json");
}
