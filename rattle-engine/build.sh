#!/bin/bash
# build.sh OUTPUT: compiles the engine in about a second, and checks no proofs. `bazel build //engine:diamondback` proves it.
# RATTLE is the rattle/ folder of a checkout of github.com/anthropics/rattle, with its compiler at build/rattle.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd) output=$(realpath "$1")
cd "${RATTLE:-$here/../../rattle/rattle}"
crates=()
for c in core os access heap global alloc std; do
  below=$([ $c = core ] || { echo core; sed -En 's|^ *(deps = \[)?"//library/([^"]*).*|\2|p' "library/$c/BUILD.bazel"; })
  crates+=("$c=library/$c/src/lib.rt$(sort -u <<< "$below" | sed '/./s/^/,/' | tr -d '\n')")
done
build/rattle build --unproved -O3 --whole-program --crate-name diamondback --output "$output" \
  --library-crates core,os,access,heap,global,alloc,std "${crates[@]}" \
  "promises=$here/promises/src/lib.rt,core,std" "diamondback=$here/engine/src/main.rs,core,std,promises"
cp "$here/../src/eval/net.bin" "$(dirname "$output")/"
