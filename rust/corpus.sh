#!/bin/sh
set -eu

cd "$(dirname "$0")"

files="fixedrangesync-rs/cases.jsonl
fixedrangesync-rs/inputs.jsonl
fixedrangeuploads-rs/cases.jsonl
fixedrangeuploads-rs/inputs.jsonl"

usage() {
  echo "usage: $0 extract|pack" >&2
  exit 2
}

[ $# -eq 1 ] || usage

case "$1" in
  extract)
    for f in $files; do
      [ -f "$f.gz" ] || { echo "missing compressed corpus: $f.gz" >&2; exit 1; }
      [ ! -e "$f" ] || { echo "refusing to overwrite existing corpus: $f" >&2; exit 1; }
    done
    for f in $files; do
      tmp="$f.tmp"
      if ! gzip -dc "$f.gz" > "$tmp"; then
        rm -f "$tmp"
        echo "failed to extract: $f.gz" >&2
        exit 1
      fi
      mv "$tmp" "$f"
      echo "extracted $f"
    done
    ;;
  pack)
    for f in $files; do
      [ -f "$f" ] || { echo "missing extracted corpus: $f" >&2; exit 1; }
    done
    for f in $files; do
      tmp="$f.gz.tmp"
      if ! gzip -n -9 -c "$f" > "$tmp"; then
        rm -f "$tmp"
        echo "failed to pack: $f" >&2
        exit 1
      fi
      mv "$tmp" "$f.gz"
      echo "packed $f.gz"
    done
    ;;
  *)
    usage
    ;;
esac
