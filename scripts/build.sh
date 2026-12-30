#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

IMAGE=easypresenter-build

docker build -t "$IMAGE" "$SCRIPT_DIR"

CACHE="$REPO_ROOT/target/docker"
mkdir -p "$CACHE/registry" "$CACHE/target"

UID_GID="$(id -u):$(id -g)"

DOCKER_RUN=(
    docker run --rm
    --user "$UID_GID"
    -v "$REPO_ROOT:/workspace"
    -v "$CACHE/registry:/usr/local/cargo/registry"
    -v "$CACHE/target:/workspace/target"
    -w /workspace
    "$IMAGE"
)

if [[ "${1:-}" == "--check" ]]; then
    "${DOCKER_RUN[@]}" cargo check --all-targets --target x86_64-pc-windows-gnu
    exit 0
fi

mkdir -p "$REPO_ROOT/dist"

"${DOCKER_RUN[@]}" cargo build --release

"${DOCKER_RUN[@]}" cargo build --release --target x86_64-pc-windows-gnu

# --remove-destination: else cp fails with "Text file busy" while a copy is running
cp --remove-destination "$CACHE/target/release/easypresenter" "$REPO_ROOT/dist/easypresenter"
cp --remove-destination "$CACHE/target/x86_64-pc-windows-gnu/release/easypresenter.exe" "$REPO_ROOT/dist/easypresenter.exe"
