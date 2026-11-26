/* One-shot gzip compression shim over the vendored Chromium zlib.
 *
 * The vendored sources are node v26.8.2 deps/zlib (Chromium's zlib fork,
 * version 1.3.2.1-motley), byte-exact with `zlib.gzipSync(body, { level: 1 })`
 * — including the gzip header's OS byte, which zutil.h derives from the same
 * platform macros node compiles with (__APPLE__ -> 0x13, WIN32 -> 0x0a).
 *
 * Scalar build on purpose: the SIMD paths are output-preserving speedups,
 * and the portable C path keeps the build identical across macOS/Linux/Windows.
 */
#include "zlib.h"

#include <string.h>

/* compressBound already covers the zlib wrapper's worst case; gzip's header
 * is a fixed 18 bytes on top of the raw deflate stream instead of zlib's 6,
 * so it is a safe upper bound for the gzip wrapper too. */
unsigned long token_monitor_gzip_bound(unsigned long input_len) {
    return compressBound(input_len) + 12;
}

/* gzip at Z_BEST_SPEED (level 1), one shot with Z_FINISH like gzipSync.
 * Returns the compressed length, or -1 on failure. `output` must have at
 * least token_monitor_gzip_bound(input_len) bytes. */
long token_monitor_gzip(const unsigned char *input, unsigned long input_len,
                        unsigned char *output, unsigned long output_cap) {
    z_stream strm;
    memset(&strm, 0, sizeof(strm));
    if (deflateInit2(&strm, 1, Z_DEFLATED, 15 + 16, 8, Z_DEFAULT_STRATEGY) != Z_OK)
        return -1;
    strm.next_in = (Bytef *)input;
    strm.avail_in = input_len;
    strm.next_out = output;
    strm.avail_out = output_cap;
    int ret = deflate(&strm, Z_FINISH);
    unsigned long have = output_cap - strm.avail_out;
    deflateEnd(&strm);
    if (ret != Z_STREAM_END)
        return -1;
    return (long)have;
}
