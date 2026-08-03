#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
IMAGE="${FIPS_LOCAL_RELAY_IMAGE:-nat-relay:latest}"
STUN_IMAGE="${FIPS_LOCAL_STUN_IMAGE:-nat-stun:latest}"
NAME="fips-delayed-advert-relay-$$"
STUN_NAME="fips-delayed-advert-stun-$$"
DATA_DIR="$(mktemp -d)"

cleanup() {
  docker rm -f "$NAME" >/dev/null 2>&1 || true
  docker rm -f "$STUN_NAME" >/dev/null 2>&1 || true
  rm -rf "$DATA_DIR"
}
trap cleanup EXIT

if ! docker image inspect "$IMAGE" >/dev/null 2>&1; then
  printf 'Local relay image %s is unavailable. Build testing/nat first or set FIPS_LOCAL_RELAY_IMAGE.\n' "$IMAGE" >&2
  exit 2
fi
if ! docker image inspect "$STUN_IMAGE" >/dev/null 2>&1; then
  printf 'Local STUN image %s is unavailable. Build testing/nat first or set FIPS_LOCAL_STUN_IMAGE.\n' "$STUN_IMAGE" >&2
  exit 2
fi

docker run -d --rm --name "$NAME" \
  -p 127.0.0.1::80 \
  -v "$ROOT_DIR/testing/nat/relay/strfry.conf:/usr/src/app/strfry.conf:ro" \
  -v "$DATA_DIR:/usr/src/app/strfry-db" \
  "$IMAGE" >/dev/null

docker run -d --rm --name "$STUN_NAME" --network host "$STUN_IMAGE" >/dev/null

RELAY_PORT="$(docker port "$NAME" 80/tcp | cut -d: -f2)"
cargo run -p fips-mobile --example delayed_advert_e2e -- \
  --relay "ws://127.0.0.1:$RELAY_PORT" \
  --stun "stun:127.0.0.1:3478" "$@"
