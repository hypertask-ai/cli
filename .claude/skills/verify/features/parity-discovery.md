# Parity and discovery

Before any token exists, a user or a newly installed agent asks the binary what it is and what it can do. Version, capability catalogue, help and an unknown command all have to work with no credential and no network.

## Sub-features

- `version` prints one line with the version and the implementation, and exits 0.
- `capabilities-json` returns the full embedded command catalogue as JSON.
- `help-no-token` prints usage without asking for a token.
- `unknown-command` names the command it could not find, lists the real ones, and exits 2. An unknown flag also exits 2.
- `missing-option` names each required option that was left out as `required option: --<name>`, and exits 2.
- `completion` prints a bash, zsh, fish or PowerShell script with no login, and `capabilities --check` proves the catalogue matches the commands.

## How to get to it (user POV)

- Run `hypertask --version` in a terminal.
- Run `hypertask capabilities --json` and pipe it into any JSON tool.
- Run `hypertask --help`, or plain `hypertask`, on a machine where nobody has logged in.
- Run `hypertask <typo>` such as `hypertask bogus-command`.

Requires artifact: a release after 0.2.74 for the exit codes and JSON failures; the other journeys work on 0.2.68 or later.

## Driving it with cli-verify

`cli-verify drive parity-discovery --bin "$HYPERTASK_BIN" --out "$EVIDENCE_DIR"` runs every journey below with no token and no network, and saves `parity-discovery.json`. The by-hand journeys follow.


Preconditions:

- `export FEATURE=parity-discovery` before the first drive, so evidence lands in `$EVIDENCE_DIR/parity-discovery/`.
- The doctor in `../SKILL.md` printed a `hypertask X.Y.Z` version and a command count above 20.
- `$VERIFY_HOME` has no `.hypertask/config.json`.

- **Version.** Run `drive version --version`. `$EVIDENCE_DIR/parity-discovery/version.exit` reads `exit=0` and `version.stdout` matches one line of `hypertask <major>.<minor>.<patch>` followed by the implementation, such as `(rust)`. When the artifact is the branch build, that version equals `repo_version` in `doctor.txt`. `version --json` prints `{"version":"X.Y.Z","runtime":"rust"}`; needs a build with HTPR-10884.
- **Catalogue.** Run `drive capabilities-json capabilities --json`. Exit 0, and the stdout parses as JSON with `name` equal to `hypertask`, `commands` containing at least `capabilities`, `login`, `status`, `task` and `project`, and a `urlFormats` member.
- **Help without a token.** Run `drive help-no-token --help`. Exit 0, stdout lists every command by group with a description and contains `capabilities --json`, and `help-no-token.stderr` does not contain `authentication token is missing`. A build with HTPR-10645 also says how to turn failure reports off: `HYPERTASK_NO_ERROR_REPORTS=1`.
- **Unknown command.** Run `drive unknown-command bogus-command`. Exit 2. The first line of `unknown-command.stderr` is `unknown command: bogus-command`, a `valid commands:` line follows, and stdout is the same JSON object as with `--json`. Needs a build with HTPR-11070.
- **Wrong command.** Run `drive typo tsk list`. Exit 2, `typo.stderr` contains `Did you mean 'hypertask task'?` and no `valid commands:` line. `boards list` names `hypertask project list`, and `doctor` names `hypertask status`. Needs a build with HTPR-10845.
- **Delete help.** Run `drive delete-help task delete --help`. Exit 0, and stdout contains `Usage: hypertask task update <id> --status Deleted`. `task delete -h` and `help task delete` print the same page. `task delete` without help exits 2, and its stderr names the same command. Needs a build with HTPR-11017.
- **JSON failures.** Run `drive unknown-flag-json --json task list --bogus`. Exit 2, and stdout is one JSON object with `success` false, `kind` `usage` and `exitCode` 2. `--json bogus-command` answers the same way.
- **Missing option.** Run `drive missing-option pages create`. Exit 2, `missing-option.stderr` contains `required option: --task`, and stdout is one JSON object with `kind` `usage`. Needs a build with HTPR-11070.
- **Completion.** Run `drive completion-bash completion bash`, then the same for `zsh`, `fish` and `powershell`. Each exits 0 and its stdout contains `--idempotency-key`. Run `drive capabilities-check capabilities --check`: exit 0 and stdout `{"ok":true,"drift":[]}`. Needs a build with HTPR-10661. `scripts/no_login_discovery_test.py <binary>` also loads the bash script and completes real command lines.
- **Proof.** Keep all `.stdout`, `.stderr` and `.exit` files. The pair `doctor.txt` plus `artifact.sha256` is what makes the run reproducible on another host.

## Gotchas

- The `--help` banner prints a version of its own that does not track the release version. Assert `--version`, never the banner, when the journey is about identity.
- `capabilities` without `--json` prints a rendered table. Assert only on the `--json` form.
- Closing the pipe early, as `| head` does, exits 141 with nothing on stderr. That is the reader leaving, not a CLI failure.
- An unknown command exits 2, while a missing token exits 10. Releases up to 0.2.74 exit 1 and 2. Both are failures, so assert the number, not `not zero`.
- A typo inside a real command, such as `hypertask task bogus`, is reported by the same contract. Drive the top-level typo for this journey and leave the subcommand case to the tests in `rust/crates/ht-cli/src/discovery.rs`.
- The chained-command shell function means `exit=...` is captured from the binary, not from a pipe. Never wrap a drive in a pipeline and then read `$?`.
