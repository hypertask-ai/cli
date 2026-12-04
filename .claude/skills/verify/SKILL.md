---
name: verify
description: "Drive the shipped Hypertask CLI the way an agent or a person does and capture proof: version and capabilities discovery, login and status, read-only board commands, and the fleet installer. Use before shipping a change to hypertask-ai/cli, when a ticket needs live proof, or when a CLI behaviour looks wrong."
---

# Verify the Hypertask CLI

`hypertask` is a single binary that talks to `https://api.hypertask.ai/api`. Verification here means running the **shipped artifact** against the real service or a loopback stub, and saving stdout, stderr, exit code and the resulting files. It never compiles: this repo builds only on GitHub-hosted CI, so the VPS runs a downloaded binary.

Read `features/README.md` before driving. Pick the one feature file the change touches, then follow it literally.

## Launch

There is no server to start. Launch means picking one artifact and pinning it by checksum.

1. Default artifact: the fleet destination, which is the binary every agent wrapper runs.

   ```bash
   REPO=$(git rev-parse --show-toplevel)
   export HYPERTASK_BIN="${HYPERTASK_BIN:-$HOME/.local/bin/hypertask}"
   export EVIDENCE_DIR="${HYPERTASK_EVIDENCE_DIR:-/tmp/hypertask-verify/$(date -u +%Y%m%dT%H%M%SZ)}"
   export VERIFY_HOME="$EVIDENCE_DIR/home"
   mkdir -p "$VERIFY_HOME" "$EVIDENCE_DIR/tmp" "$EVIDENCE_DIR/discovery-and-capabilities"
   sha256sum "$HYPERTASK_BIN" | tee "$EVIDENCE_DIR/artifact.sha256"
   env -i HOME="$VERIFY_HOME" PATH=/usr/bin:/bin HYPERTASK_NO_ERROR_REPORTS=1 \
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

Ready means the doctor below printed a version and a command count. Every drive runs with a fresh `HOME="$VERIFY_HOME"`, so no saved token, no inherited `HT_TOKEN` and no client config from the host leaks into the run. `HYPERTASK_NO_ERROR_REPORTS=1` stops the CLI from filing feedback tickets when a journey hits an unexpected failure.

## Doctor

One read-only check. Run it first, and again whenever a journey looks wrong.

```bash
{
  printf 'binary=%s\n' "$HYPERTASK_BIN"
  sha256sum "$HYPERTASK_BIN"
  printf 'artifact_version=%s\n' "$(env -i HOME="$VERIFY_HOME" PATH=/usr/bin:/bin \
    HYPERTASK_NO_ERROR_REPORTS=1 "$HYPERTASK_BIN" --version 2>&1)"
  printf 'repo_version=%s\n' "$(grep -o 'number = "[^"]*"' "$REPO/src/version.zig" | cut -d'"' -f2)"
  printf 'scratch_config=%s\n' "$(ls "$VERIFY_HOME/.hypertask/config.json" 2>/dev/null || echo none)"
  printf 'capabilities=%s\n' "$(env -i HOME="$VERIFY_HOME" PATH=/usr/bin:/bin \
    HYPERTASK_NO_ERROR_REPORTS=1 "$HYPERTASK_BIN" capabilities --json |
    python3 -c 'import json,sys; print(len(json.load(sys.stdin)["commands"]))')"
} 2>&1 | tee "$EVIDENCE_DIR/doctor.txt"
```

Read it like this:

- `artifact_version` must start with `hypertask ` and end with ` (zig)`. Anything else means the wrong file, or a Node build of the CLI.
- `scratch_config=none` proves the run is isolated. `scratch_config=...config.json` means the scratch home was reused; start a new `EVIDENCE_DIR`.
- `capabilities=N` with `N` above 20 means the embedded catalogue parsed.
- `repo_version` different from the version inside `artifact_version` names a stale artifact. Keep driving the journeys whose `Requires artifact` line the artifact satisfies, and report the rest as **not provable with this artifact**, with both version numbers. Do not call that a pass.

## Drive

Every call uses the same shape, and every call keeps its four pieces of evidence: command, stdout, stderr, exit code. `FEATURE` is the feature file you are following, without `.md`, so evidence lands in `$EVIDENCE_DIR/<feature>/`.

```bash
export FEATURE=discovery-and-capabilities
drive() {
  local name=$1; shift
  local out="$EVIDENCE_DIR/$FEATURE"
  local status=0
  mkdir -p "$out"
  env -i HOME="$VERIFY_HOME" PATH=/usr/bin:/bin HYPERTASK_NO_ERROR_REPORTS=1 \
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

That removes the scratch home and the downloads. The job that started the loopback stub shuts it down itself. Kill nothing by process name. `$EVIDENCE_DIR` stays: it is the deliverable, and it is what you attach to the ticket.

## Feature map

- [Discovery and capabilities](./features/discovery-and-capabilities.md)
- [Auth and status](./features/auth-and-status.md)
- [Board and tasks](./features/board-and-tasks.md)
- [Fleet install](./features/fleet-install.md)

After a merge that changes CLI behaviour, run `/maintain-verification-skill` to bring this map back in line.
