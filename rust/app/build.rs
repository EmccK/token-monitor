// Builds the vendored Chromium zlib (node v26.8.2 deps/zlib, version
// 1.3.2.1-motley) scalar compression path. Byte-exact with the node hub's
// `zlib.gzipSync(body, { level: Z_BEST_SPEED })` — see zlib/gzshim.c.
fn main() {
    cc::Build::new()
        .include("zlib")
        .file("zlib/gzshim.c")
        .file("zlib/deflate.c")
        .file("zlib/trees.c")
        .file("zlib/zutil.c")
        .file("zlib/crc32.c")
        .file("zlib/adler32.c")
        .file("zlib/compress.c")
        .warnings(false)
        .compile("tmgzip");
}
