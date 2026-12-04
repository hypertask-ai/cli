# Fleet install

The VPS fleet runs one binary at `~/.local/bin/hypertask`. Two scripts keep it that way: `install-fleet.sh` puts an artifact in place, and the pull timer checks the latest GitHub release every 15 minutes and installs it. A broken installer either leaves an agent wrapper running an old build or replaces the wrong file, and neither shows up until someone's command misbehaves.

## Sub-features

- `install-fleet` copies an artifact to the destination, replaces a symlinked destination's target, and keeps the mode 755.
- `install-fleet-rollback` removes binaries and state markers when a first install fails part way.
- `pull-install-dry-run` prints what the timer setup would write and writes nothing.
- `fleet-pull` installs the release named by the pull API, and skips when the installed tag and checksum already match.
- `timer-units` writes a oneshot service and a 15 minute timer, and enables them through `systemctl --user`.

## How to get to it (user POV)

- Run `bash scripts/install-fleet.sh <artifact>` to install a build by hand.
- Run `bash scripts/fleet-pull-install.sh` to move the fleet onto the release pull timer.
- Run `bash scripts/fleet-pull-install.sh --dry-run` to see what that would do first.
- Let `systemctl --user status hypertask-fleet-pull.timer` show the timer firing.

Requires artifact: the scripts in the branch. This journey needs no binary and no network.

## Driving it with the shipped binary

Preconditions:

- `export FEATURE=fleet-install` before the first drive, so evidence lands in `$EVIDENCE_DIR/fleet-install/`.
- Run from `$REPO`.
- Nothing in this journey reads or writes the real fleet destination. Every script under test sets `HOME` and `PATH` to its own temp directory, and the runs below add an isolated `HOME` on top.
- `bash`, `cmp`, `sha256sum` and `stat` on `PATH`.

- **Installer test suite.** Run `env -i HOME="$EVIDENCE_DIR/tmp/install-home" PATH=/usr/bin:/bin bash scripts/install_fleet_test.sh | tee "$EVIDENCE_DIR/fleet-install/install_fleet_test.txt"`. Exit 0 and the last line is `fleet install tests passed`. The suite covers a plain destination, a destination that is a symlink to a release file, a first install that fails and must leave no binaries or markers behind, and the generated units.
- **Confirmation that the live fleet is untouched.** After the suite, run `sha256sum "$HYPERTASK_BIN"` again and require the same digest as `artifact.sha256`. A changed digest means the suite reached the real destination, which is a bug in the test, not a pass.
- **Pull suite.** Run `env -i HOME="$EVIDENCE_DIR/tmp/pull-home" PATH=/usr/bin:/bin bash scripts/fleet_pull_test.sh | tee "$EVIDENCE_DIR/fleet-install/fleet_pull_test.txt"`. Exit 0, the output contains `ok timer setup with fake systemctl and side-effect-free dry run`, and the last line is `fleet pull tests passed`. The suite serves releases from a `file://` URL, so no network and no GitHub call happens.
- **Dry-run safety.** Run:

  ```bash
  DRY_HOME="$EVIDENCE_DIR/tmp/dry-home"; mkdir -p "$DRY_HOME"
  env -i HOME="$DRY_HOME" PATH=/usr/bin:/bin bash scripts/fleet-pull-install.sh --dry-run | tee "$EVIDENCE_DIR/fleet-install/dry-run.txt"
  find "$DRY_HOME" -mindepth 1
  ```

  Exit 0, `dry-run.txt` contains the four `Would ...` lines and the `systemctl --user daemon-reload` line, and `find` prints nothing. An empty `find` is the actual proof: the dry run touched no file, no unit and no timer.
- **Rejection of a stray argument.** Run `env -i HOME="$DRY_HOME" PATH=/usr/bin:/bin bash scripts/fleet-pull-install.sh --force`. Exit 1 and stderr is `usage: ... --dry-run`. A typo must not quietly install the timer.
- **Proof.** Keep `install_fleet_test.txt`, `fleet_pull_test.txt`, `dry-run.txt` and the empty `find` output.

## Gotchas

- `install-fleet.sh` also writes `$HOME/.npm-global/bin/hypertask` and whichever `hypertask` wins `PATH`, when those files exist. Without an isolated `HOME` a suite run replaces a live agent wrapper. Check the destination digest before and after, every time.
- A dry run is proven by the empty `find`, not by the absence of an error. Some dry runs still write state files.
- `stat -c '%a'` fails on macOS. These suites are Linux only, which matches the fleet host.
- The pull suite fakes `systemctl` through `TEST_LOG`. If that log is missing from the run, the suite silently skipped the timer step instead of failing it.
- These suites prove the scripts, not the published release. Proving a real fleet update needs a tagged release, which is the release workflow's job, not this journey's.
