---
name: verify
description: "Drive any compiled Hypertask CLI binary (Rust since 0.2.72, Zig before) the way an agent or a person does and capture proof: parity and discovery, auth and context, tasks and comments, boards and views, rate-limit and outage stress with safe retried creates, a sandbox-board write round trip, and the fleet installer. Use before shipping a change to hypertask-ai/cli, when a ticket needs live proof, or when a CLI behaviour looks wrong."
---

# Verify the Hypertask CLI

`hypertask` is a single binary that talks to `https://api.hypertask.ai/api`. Verification here means running the **shipped artifact** against the real service or a loopback stub, and saving stdout, stderr, exit code and the resulting files. It never compiles: this repo builds only on GitHub-hosted CI, so the VPS runs a downloaded binary.

The fast path is `bin/cli-verify` (see Helpers): one command per feature, identical for every compiled binary. Read `features/README.md` before driving. Pick the one feature file the change touches, then follow it literally.

## Launch

There is no server to start. Launch means picking one artifact and pinning it by checksum.

1. Default artifact: the fleet destination, which is the binary every agent wrapper runs.

   ```bash
   REPO=$(git rev-parse --show-toplevel)
   export HYPERTASK_BIN="${HYPERTASK_BIN:-$HOME/.local/bin/hypertask}"
   export EVIDENCE_DIR="${HYPERTASK_EVIDENCE_DIR:-/tmp/hypertask-verify/$(date -u +%Y%m%dT%H%M%SZ)}"
   export VERIFY_HOME="$EVIDENCE_DIR/home"
   mkdir -p "$VERIFY_HOME" "$EVIDENCE_DIR/tmp"
   sha256sum "$HYPERTASK_BIN" | tee "$EVIDENCE_DIR/artifact.sha256"
   env -i HOME="$VERIFY_HOME" PATH=/usr/bin:/bin HYPERTASK_NO_ERROR_REPORTS=1 HYPERTASK_NO_AUTO_UPDATE=1 \
     "$HYPERTASK_BIN" --version | tee "$EVIDENCE_DIR/run.env"
   ```

2. When the change under test is newer than the release the fleet destination runs, use the release artifact instead. Verify its checksum before trusting it:

   ```bash
   gh release download "v$WANTED" --repo hypertask-ai/cli \
     --pattern 'hypertask-linux-x86_64' --pattern 'checksums.txt' --dir "$EVIDENCE_DIR/tmp"
   cd "$EVIDENCE_DIR/tmp" && sha256sum --check --strict --ignore-missing checksums.txt
   export HYPERTASK_BIN="$EVIDENCE_DIR/tmp/hypertask-linux-x86_64"
   chmod 755 "$HYPERTASK_BIN"
   ```

Ready means the doctor below printed a version and a command count. Every drive runs with a fresh `HOME="$VERIFY_HOME"`, so no saved token, no inherited `HT_TOKEN` and no client config from the host leaks into the run. `HYPERTASK_NO_ERROR_REPORTS=1` stops the CLI from filing feedback tickets when a journey hits an unexpected failure. `HYPERTASK_NO_AUTO_UPDATE=1` keeps the binary under test from replacing itself with the latest release.

## Doctor

One read-only check. Run it first, and again whenever a journey looks wrong. `"$REPO/.claude/skills/verify/bin/cli-verify" doctor --bin "$HYPERTASK_BIN" --out "$EVIDENCE_DIR"` does it in one step against the loopback stub; the long form below also compares the repo version.

```bash
{
  printf 'binary=%s\n' "$HYPERTASK_BIN"
  sha256sum "$HYPERTASK_BIN"
  printf 'artifact_version=%s\n' "$(env -i HOME="$VERIFY_HOME" PATH=/usr/bin:/bin \
    HYPERTASK_NO_ERROR_REPORTS=1 HYPERTASK_NO_AUTO_UPDATE=1 "$HYPERTASK_BIN" --version 2>&1)"
  printf 'repo_version=%s\n' "$(sed -n '/^\[workspace\.package\]/,/^\[workspace\.lints/s/^version = "\(.*\)"$/\1/p' "$REPO/rust/Cargo.toml")"
  printf 'scratch_config=%s\n' "$(ls "$VERIFY_HOME/.hypertask/config.json" 2>/dev/null || echo none)"
  printf 'capabilities=%s\n' "$(env -i HOME="$VERIFY_HOME" PATH=/usr/bin:/bin \
    HYPERTASK_NO_ERROR_REPORTS=1 HYPERTASK_NO_AUTO_UPDATE=1 "$HYPERTASK_BIN" capabilities --json |
    python3 -c 'import json,sys; print(len(json.load(sys.stdin)["commands"]))')"
} 2>&1 | tee "$EVIDENCE_DIR/doctor.txt"
```

Read it like this:

- `artifact_version` must match `hypertask X.Y.Z (<impl>)`, where `<impl>` is `rust`, or `zig` for releases up to 0.2.71. Anything else means the wrong file, or a Node build of the CLI.
- `scratch_config=none` proves the run is isolated. `scratch_config=...config.json` means the scratch home was reused; start a new `EVIDENCE_DIR`.
- `capabilities=N` with `N` above 20 means the embedded catalogue parsed.
- `repo_version` different from the version inside `artifact_version` names a stale artifact. Keep driving the journeys whose `Requires artifact` line the artifact satisfies, and report the rest as **not provable with this artifact**, with both version numbers. Do not call that a pass.

## Drive

Every call uses the same shape, and every call keeps its four pieces of evidence: command, stdout, stderr, exit code. `FEATURE` is the feature file you are following, without `.md`, so evidence lands in `$EVIDENCE_DIR/<feature>/`.

```bash
export FEATURE=parity-discovery
drive() {
  local name=$1; shift
  local out="$EVIDENCE_DIR/$FEATURE"
  local status=0
  mkdir -p "$out"
  env -i HOME="$VERIFY_HOME" PATH=/usr/bin:/bin HYPERTASK_NO_ERROR_REPORTS=1 HYPERTASK_NO_AUTO_UPDATE=1 \
    "$HYPERTASK_BIN" "$@" >"$out/$name.stdout" 2>"$out/$name.stderr" || status=$?
  printf 'exit=%s\ncommand=%s %s\n' "$status" "$HYPERTASK_BIN" "$*" >"$out/$name.exit"
}
```

`|| status=$?` matters: most journeys expect a nonzero exit, and a bare call kills a `set -e` shell before it records one.

- Assert on the exact bytes: exit code, first stdout line, JSON keys. Never on a screenshot of a terminal.
- `--json` output is the stable surface. Human output is a table and is allowed to change.
- Network journeys use the real API or, for device login, the loopback stub the repo already ships, which never leaves `127.0.0.1`.
- A journey that needs a board token takes it from `HYPERTASK_QA_TOKEN` in the shell. Never write a token into `$EVIDENCE_DIR`.

Each feature file names the artifact version its journeys need. A journey the artifact cannot reach is reported as skipped with the reason, never as passed.

## Evidence

`$EVIDENCE_DIR` holds the run:

- `run.env` and `artifact.sha256` pin the artifact and its version.
- `doctor.txt` is the isolation and readiness record.
- `<feature>/<journey>.stdout`, `.stderr`, `.exit` for every call.
- `<feature>/*.json` for saved responses you assert against later.
- `$EVIDENCE_DIR/home` is the disposable `HOME`, including `home/.hypertask/config.json` after a login journey. It is part of the proof: read it back rather than trusting the command's own success message.

Proof standards:

- Capture the action and the result. A version string alone is not proof that the artefact is the fleet one; the checksum plus the destination path is.
- Verify side effects where they belong: the token file under `$VERIFY_HOME`, the files the installer wrote, the timer unit it created.
- A dry run is proven by observing that nothing was written, not by its name.

## Cleanup

```bash
rm -rf "$VERIFY_HOME" "$EVIDENCE_DIR/tmp"
```

That removes the scratch home and the downloads. `cli-verify` removes its own temp `HOME` and stops its stub before it writes evidence. The job that started the loopback stub shuts it down itself. Kill nothing by process name. `$EVIDENCE_DIR` stays: it is the deliverable, and it is what you attach to the ticket.

## Helpers

`bin/cli-verify` (Python 3.9+, standard library only) drives one binary and prints one JSON object: `{command, ok, binary, target, data, evidence, error}`. Exit 0 means every step passed.

```bash
V="$REPO/.claude/skills/verify/bin/cli-verify"
"$V" doctor --bin "$HYPERTASK_BIN" --out "$EVIDENCE_DIR"
"$V" drive parity-discovery --bin "$HYPERTASK_BIN" --out "$EVIDENCE_DIR"
"$V" drive fault-and-stress --bin "$HYPERTASK_BIN" --out "$EVIDENCE_DIR"
"$V" drive tasks-comments --bin target/release/hypertask --stub --out "$EVIDENCE_DIR/rust"
HYPERTASK_QA_TOKEN=... "$V" drive boards-views --bin "$HYPERTASK_BIN" --api-url https://api.hypertask.ai/api --out "$EVIDENCE_DIR"
HYPERTASK_QA_TOKEN=... "$V" drive write-idempotency --bin "$HYPERTASK_BIN" --api-url https://api.hypertask.ai/api --out "$EVIDENCE_DIR"
```

- `--bin` (or `--binary`) is the only thing that changes between builds. Every area asserts the same exit codes, JSON keys and stub routes, so a pass on two builds is a parity proof. `parity-discovery`, `auth-context` and `fault-and-stress` need a release after 0.2.74, which gave each failure its own exit code.
- Areas: `parity-discovery`, `auth-context`, `tasks-comments`, `boards-views`, `fault-and-stress`, `write-idempotency`, one per feature file. `doctor` lists them under `data.drives` with what each proves and whether it can run live.
- `fault-and-stress` swaps the read-only stub for a loopback server that rate-limits, fails and drops requests, and accepts creates. It refuses `--api-url`, so it can never write to a real board.
- `write-idempotency` creates one temporary task on `--board` (default QA Sandbox 7049) and deletes it. Boards 15 and 4060 exit 2 before any request.
- The `test` job in `.github/workflows/ci.yml` runs every drive `doctor` lists against the release binary. Auto-merge waits for that job, so a failing drive blocks the merge and a new area is covered without editing CI.
- Each run gets a fresh `tempfile.mkdtemp` `HOME` and an allowlisted environment, so `~/.hypertask/config.json`, `HT_TOKEN` and `HYPERTASKS_JWT_TOKEN` from the host never reach the binary. The temp `HOME` is removed in `finally`; `<out>/<area>.json` (or `doctor.json`) is written after that and survives.
- `--stub` is the default: outside `fault-and-stress` and `write-idempotency`, a read-only HTTP server on `127.0.0.1:0` with fixed boards, tickets, comments and views. It answers 401 to any other token, 404 to an unknown route, 400 to a wrong query key and 405 to a write, and each read must echo a stub value, so a pass proves the CLI called the right route. `stub_requests` in the evidence lists them.
- `--api-url` drives a live API with `HYPERTASK_QA_TOKEN`, or else `HYPERTASKS_JWT_TOKEN`, passed by environment only. Every command it runs is a read, except in `write-idempotency`.
- Stdout and evidence are redacted: known tokens, `Bearer ...` and `eyJ...` become `[REDACTED]`. Never paste a token elsewhere in `$EVIDENCE_DIR`.
- `python3 scripts/verify_skill_test.py [binary]` checks this skill's layout and runs the helper offline against the binary, `rust/target/release/hypertask`, or a mock CLI.

## Feature map

- [Parity and discovery](./features/parity-discovery.md)
- [Auth and context](./features/auth-context.md)
- [Tasks and comments](./features/tasks-comments.md)
- [Boards and views](./features/boards-views.md)
- [Faults and stress](./features/fault-and-stress.md)
- [Write idempotency](./features/write-idempotency.md)
- [Fleet install](./features/fleet-install.md)

After a merge that changes CLI behaviour, run `/maintain-verification-skill` to bring this map back in line.
