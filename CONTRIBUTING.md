# Working on InstantCompute

Use stable Rust. Run these from the repository root.

```sh
rustup target add wasm32-unknown-unknown
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --locked -p ic-worker --release --target wasm32-unknown-unknown
```

## Test the compiled Worker

The optional runtime test exercises the packaged WebAssembly with mocked outbound requests. It checks OIDC audience validation, eight concurrent callers sharing two slots, duplicate webhook delivery, JIT registration and cleanup. It needs Node, npm and the matching Workers runtime. The following uses the Miniflare 4 harness with Wrangler's newer workerd binary.

```sh
cargo install worker-build --version 0.9.0 --locked
(cd worker && worker-build --release --no-opt)
tools=$(mktemp -d)
npm install --prefix "$tools" miniflare@4.20260730.0
npm install --prefix "$tools/runtime" wrangler@4.176.0
NODE_PATH="$tools/node_modules" \
  MINIFLARE_WORKERD_PATH="$tools/runtime/node_modules/workerd/bin/workerd" \
  node tests/worker.cjs
```

## Adding a provider

1. Add a variant to `Provider` in `core/src/lib.rs`. Map native usage into capacity windows and price eligibility. If quotas differ, extend the shared model explicitly instead of inventing equivalent limits.
2. Implement authentication, endpoint construction, error handling and CLI execution for the new provider. Check all call sites in `src/main.rs` and `worker/src/lib.rs`. The current headers, CLI flags and API path conventions are InstaBox-specific.
3. Decide which features the provider supports. Keep runner provisioning disabled until you have implemented its lifecycle in `worker/src/runners.rs`. Test pins, missing capacity, rejection, ambiguous failures and cleanup.
4. Add sanitized fixtures and update the README. Never commit workflow tokens, account dumps or machine state.

Report security issues privately to the repository maintainers. Keep credentials out of logs and public issues.
