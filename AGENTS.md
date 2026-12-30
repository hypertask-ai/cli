# Agent guide: the native Hypertask CLI

`hypertask` is the Rust implementation of the Hypertask CLI, in `rust/`. It is meant to replace the Node implementation (`@hypertask/hypertask_cli`, source in `valentinyeo/hypertask-mcp`). Retirement plan: https://app.hypertask.ai/detail/project-15/5747

Any agent can work in this repo. There are no specialist agents.

## Build, test, run

```bash
(cd rust && cargo build --release --locked)
(cd rust && cargo test --all-targets --locked)
./rust/target/release/hypertask status
./rust/target/release/hypertask capabilities --json    # full command catalogue
```

Builds and tests run on GitHub-hosted CI, never on the shared VPS. `rust/rust-toolchain.toml` pins the Rust version, and rustup applies it only when Cargo runs inside `rust/`. Change `rust-version` in `rust/Cargo.toml` with it. The version lives in `rust/Cargo.toml` under `[workspace.package]`; keep the three `ht-*` entries in `rust/Cargo.lock` and `BINARY_VERSION` in `npm/install.cjs` equal to it. Bump `version` in `npm/package.json` too, or the release skips npm.

`hypertask` talks to the same `/api/mcp/*` routes and reads the same token file as the Node implementation.

## Typed API boundary

`rust/crates/ht-api` holds the request and reply types for the task and comment routes. Send a request with `ht_api::body` and read a reply with `Reply::<T>::parse`: a missing or mistyped required field is then a server error (exit 7). Print `Reply::raw`, never a re-serialized type, so the output keeps the server's exact JSON.

`generated.rs` in that crate comes from `spec/openapi.json`, a copy of Hypertask's OpenAPI spec. Never edit it: change the spec copy or the tables in `scripts/gen_openapi_models.py`, then run `python3 scripts/gen_openapi_models.py`. CI runs it with `--check` and fails when the file is out of date.

On pull requests, CI also runs `python3 scripts/gen_openapi_models.py --check-live`, which fails when the live spec has something `spec/openapi.json` lacks. A copy that is ahead of live passes, so it can be refreshed before a server deploy.

## Shipping a change

Branch off `main`, push, open a PR with base `main`, and enable auto-merge (`gh pr merge --auto --squash`). Auto-merge is on for this repo. There is no branch protection, so a green PR merges itself.

The fleet destination is `~/.local/bin/hypertask`. Install also replaces whichever `hypertask` wins `PATH` when that is a different file, and it replaces `~/.npm-global/bin/hypertask` when that file exists even if this job's PATH is empty. Agent wrappers run `hypertask` from a login PATH, and npm-global often sits first. Destination symlinks are kept; the target is replaced. GATES G5 is `cmp` against the destination, `command -v hypertask` when it exists, and the npm-global wrapper when it exists.

To move fleet install to a pull timer, the VPS user runs `bash scripts/fleet-pull-install.sh` (or previews with `--dry-run`). The user timer checks the latest published GitHub release every 15 minutes, verifies its checksum and version, and installs through a local copy of `install-fleet.sh`. State is kept in `~/.local/state/hypertask-cli/installed-tag` and `installed-sha256`. Fleet updates follow release tags, not merges to `main`. CI builds and tests on GitHub-hosted `ubuntu-latest`, including baseline x86_64 and isolated fleet shell tests.

For a manual recovery install, download `hypertask-linux-x86_64` and `checksums.txt` from the same GitHub release, verify the binary with `sha256sum --check --strict`, then run:

```bash
chmod 755 /path/to/hypertask-linux-x86_64
bash scripts/install-fleet.sh /path/to/hypertask-linux-x86_64
```

## Both implementations are live: fix behaviour in both

While the Node implementation still exists, a change to how a command behaves belongs in both implementations. The Node source is `~/projects/hypertask-mcp`, code under `CLI/cli_anything/hypertask/`, tests via `npx vitest run cli_anything/hypertask/tests/`.

Say in your PR which implementation you covered. A fix in one implementation only is half a fix, and the gap stays invisible until someone hits it. Real example: https://app.hypertask.ai/detail/project-15/5661 was fixed in Node, and https://app.hypertask.ai/detail/project-15/5746 exists purely because the same bug is still live here.

## Board reads take `--project`

`project manifest`, `project members`, `project sections`, `project labels`, `project playbook`, and `project instructions` accept the board as `--project <id>` or as the positional id, matching the task commands. Two different boards named in one call is an error, and naming none is an error.

## Output for people and for programs

A terminal gets readable text; a pipe gets the server's exact JSON, or on failure the same JSON object as `--json`. The switch is `is_for_a_person` in `rust/crates/ht-cli/src/output.rs`, and `scripts/human_terminal_test.py` proves both sides on a real pseudo-terminal. An agent that runs on a terminal should set `HYPERTASK_OUTPUT=json` or pass `--json`. Lists get their columns from `LISTS` in `output/views.rs`; every other reply uses the general layout.
