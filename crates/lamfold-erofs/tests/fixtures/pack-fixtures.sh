#!/bin/bash
# Store every raw image and payload in this directory as NAME.zst (zstd -19).
# The images are mostly zero padding, so they pack to about half their size, and
# tests/support/fixture.rs unpacks them. Each regenerate script ends by running
# this; craft-hostile.py output needs a manual run.
set -euo pipefail
cd "$(dirname "$0")"
for f in *.erofs *.img *.payload *.blob; do
  [ -e "$f" ] || continue
  zstd -19 -q -f --rm -T1 "$f" -o "$f.zst"
done
