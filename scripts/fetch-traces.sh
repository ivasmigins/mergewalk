#!/usr/bin/env sh
# Download the editing traces used by the tests and benchmarks (~2.5 MB).
set -e
cd "$(dirname "$0")/../traces/raw"
BASE=https://raw.githubusercontent.com/josephg/editing-traces/master
for f in sequential_traces/automerge-paper sequential_traces/rustcode sequential_traces/sveltecomponent \
         sequential_traces/seph-blog1 concurrent_traces/friendsforever concurrent_traces/clownschool; do
  [ -f "$(basename $f).json.gz" ] || curl -sfLO "$BASE/$f.json.gz"
done
ls -la
