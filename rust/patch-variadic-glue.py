#!/usr/bin/env python3
"""Apply the variadic-shim glue patch to a unit's generated index.cjs.

Units whose shim declares `function fn(...args)` bridge to a single Rust
parameter `Option<Vec<Value>>` holding the whole argument vector. The generic
generated glue encodes only parameter zero, so calls with more than one
argument (or zero) reach the port mangled. The patch rebinds each wrapper to
pack the variadic list itself as that one structured parameter.

`rust-anything build` does not regenerate index.cjs, so the patch survives the
normal build/diff/gate loop. `rust-anything refresh` does regenerate it —
re-apply with: python3 rust/patch-variadic-glue.py rust/<unit>-rs
"""
import sys
import pathlib

MARKER = "variadic shim whose single Rust parameter"

def patch(crate: pathlib.Path) -> str:
    index = crate / "index.cjs"
    text = index.read_text()
    if MARKER in text:
        return "already patched"
    anchor = "// Classes: a JS class around the native one, converting arguments and results."
    if anchor not in text:
        return "ANCHOR MISSING — inspect index.cjs layout"
    patch_block = """// Every export in this unit is a variadic shim whose single Rust parameter is the whole
// argument vector. The generic writer above encodes only parameter zero, so rebind these
// wrappers to pack the variadic list itself as that one structured parameter.
for (const [name, [, result, isAsync]] of Object.entries(specs)) {
  const call = native[name]
  const out = convert(result)
  module.exports[name] = isAsync
    ? async (...a) => out(await call(encode(a)))
    : (...a) => out(call(encode(a)))
}
"""
    text = text.replace(anchor, patch_block + anchor, 1)
    index.write_text(text)
    return "patched"

if __name__ == "__main__":
    for arg in sys.argv[1:]:
        print(arg, patch(pathlib.Path(arg)))
