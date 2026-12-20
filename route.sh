#!/usr/bin/env bash
set -euo pipefail
valid='^[a-zA-Z0-9_.-]{1,100}$'
[[ "$IC_FALLBACK" =~ $valid ]] || exit 2
if [[ -n "$IC_COORDINATOR" ]]; then
  [[ "$IC_COORDINATOR" == https://* ]] || exit 2
  if [[ -z "$IC_TOKEN" ]]; then
    IC_TOKEN=$(curl --max-time 10 -fsSG -H "Authorization: bearer $ACTIONS_ID_TOKEN_REQUEST_TOKEN" \
      --data-urlencode "audience=$IC_COORDINATOR" "$ACTIONS_ID_TOKEN_REQUEST_URL" | jq -er .value)
    echo "::add-mask::$IC_TOKEN"
  fi
  # Call the Rust scheduler directly to avoid compiling the CLI on a fresh runner.
  if ! label=$(curl --max-time 15 -fsS -H "Authorization: Bearer $IC_TOKEN" \
    -H "Content-Type: application/json" -d '{"runner":true}' "${IC_COORDINATOR%/}/reserve" | jq -er '.runner | strings'); then
    echo "::warning::No reservation available, using fallback"
    label=$IC_FALLBACK
  fi
else
  unset IC_COORDINATOR
  export IC_CONFIG="${POOL_PATH:-$GITHUB_ACTION_PATH/examples/pool.json}"
  # Build from the action directory so the caller's Cargo configuration is ignored.
  label=$(cd "$GITHUB_ACTION_PATH" && IC_CONFIG="$([[ "$IC_CONFIG" = /* ]] && echo "$IC_CONFIG" || echo "$GITHUB_WORKSPACE/$IC_CONFIG")" \
    cargo run --locked --quiet -- route --runner --fallback "$IC_FALLBACK")
fi
[[ "$label" =~ $valid ]] || exit 2
printf 'runner=%s\n' "$label" >> "$GITHUB_OUTPUT"
