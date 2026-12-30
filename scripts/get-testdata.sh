#!/bin/sh
# Downloads the import sources into testdata/, all at once; files already there are skipped.
set -eu
cd "$(dirname "$0")/.."
mkdir -p testdata

# the same commit as COMMIT in src/import.rs
bibles=https://raw.githubusercontent.com/scrollmapper/bible_databases/59b18c5af5845728c275d5b7178ad0d024172b1f/formats/json

get() {
    [ -f "testdata/$2" ] && return 0
    # download under another name, so a cut-off file is never taken for a whole one
    curl -fsSL -A easypresenter -o "testdata/$2.part" "$1"
    mv "testdata/$2.part" "testdata/$2"
}

get "$bibles/KJV.json" KJV.json & a=$!
get "$bibles/TagAngBiblia.json" TagAngBiblia.json & b=$!
get https://a.openbible.info/data/topic-scores.zip topic-scores.zip & c=$!
# wait one by one: a bare `wait` hides failures
status=0
for pid in $a $b $c; do wait "$pid" || status=1; done
exit $status
