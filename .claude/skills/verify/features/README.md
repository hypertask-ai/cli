# Hypertask CLI verification map

This directory is the maintained source for proving the shipped `hypertask` binary behaves the way an agent or a person needs. Read this index, run the doctor in `../SKILL.md`, then follow the one feature file the change touches.

## Baseline preconditions

- An artifact exists at `$HYPERTASK_BIN`, by default the fleet destination `~/.local/bin/hypertask`. Its `sha256sum` is saved in `$EVIDENCE_DIR/artifact.sha256`.
- `HOME="$VERIFY_HOME"` is a fresh directory inside `$EVIDENCE_DIR`. No token, no `~/.hypertask/config.json` and no `HT_TOKEN` from the host reaches a drive.
- `python3` 3.9 or later is on `PATH` for the JSON assertions and the loopback login stub.
- Network journeys reach `https://api.hypertask.ai/api`. The device login journey uses only `127.0.0.1`.
- No `cargo build` and no `cargo test` anywhere in a verification run. This repo compiles on GitHub-hosted CI; the VPS runs the released binary.

## Driving conventions

- Start every journey from the doctor's output unless the feature file says otherwise.
- Treat every command as literal, including quoting and flag order.
- Run terminal calls through the `drive` helper in `../SKILL.md`. It keeps stdout, stderr and the exit code per call.
- Assert the exit code first, then the stable surface: the JSON document, or the exact first line of stderr.
- A journey that the artifact cannot reach is reported as skipped with the artifact version and the version it needs. Never as passed.

## Proof and skip reporting

- Proof is the four pieces: command, stdout, stderr, exit code, plus any file the call changed.
- Login proof reads the token file back under `$VERIFY_HOME/.hypertask/config.json`. The CLI's own success message is not proof.
- Board reads are proven read-only by using a token without write scope, and by never calling a mutating command in a run. Only `write-idempotency` writes, and only to a sandbox board.
- Installer proof compares the installed bytes with the artifact, and shows the units the dry run did not write.
- Report an unreachable path with the command attempted and the unmet precondition. Never report one entry point as proven through another.

## Feature entry contract

Each feature file opens with an H1 and one paragraph of user-visible behaviour, then exactly four H2 sections in this order: `Sub-features`, `How to get to it (user POV)`, `Driving it with cli-verify`, `Gotchas`. `fleet-install.md` drives scripts, not the binary, so its third H2 is `Driving it with the shipped binary`. The driving section names its `cli-verify` area first, then `Preconditions:` for the by-hand journeys, and pairs each user action with an exact command and an observable result.

## Features

- [Parity and discovery](./parity-discovery.md) covers `--version`, the capability catalogue, help without a token, and the unknown-command and missing-token contracts.
- [Auth and context](./auth-context.md) covers `status --json` in every token state, `context --json`, login, and the loopback approval stub.
- [Tasks and comments](./tasks-comments.md) covers read-only ticket reads: task list, task get, task search, comment list.
- [Boards and views](./boards-views.md) covers board reads: manifest, sections, labels, saved views.
- [Faults and stress](./fault-and-stress.md) covers rate-limit bursts, outages, retried creates that must save one item, wrong-board errors, and `skills create --markdown`.
- [Write idempotency](./write-idempotency.md) covers one task created twice with the same key on a sandbox board, then deleted.
- [Fleet install](./fleet-install.md) covers the fleet installer, the release pull timer, and dry-run safety.
