# Auth and context

Signing in is the first thing a new agent does. It either approves in a browser through a five-minute code, pastes a token it already has, or reads where it currently stands. `status --json` has to tell the truth about all three states: no token, a saved token nobody has checked, and a working token.

## Sub-features

- `login-browser-approval` starts a device login, prints the approval link before it starts polling, and saves the issued token.
- `login-json` prints the approval as one JSON object with `status`, `approvalUrl` and `expiresAt`.
- `login-code` accepts a five-minute agent code and rejects a malformed one without touching the network.
- `login-token` saves a supplied token and keeps any management key already on disk.
- `status-no-token` reports `missing_token` and exits 10.
- `status-bad-token` reports `invalid_token` and exits 10 when the API answers 401.
- `context` merges the user context, the board list and `urlFormats` into one JSON document.
- `status-unverified` reports `unverified` with `hasToken` true after a token was saved but never confirmed.

## How to get to it (user POV)

- Run `hypertask login` and open the link it prints.
- Run `hypertask login --json` when a program is watching the output.
- Run `hypertask login --code <code>` with the code shown at `https://app.hypertask.ai/login/agent`.
- Run `hypertask login --token <jwt>` with a token copied from `https://app.hypertask.ai/agents`.
- Run `hypertask status --json` at any time.

Requires artifact: `login --token`, `login --code` and `status` work on 0.2.68 and later. The printed browser approval link and `login --json` need 0.2.69 or later, the version at commit `f337d03`.

## Driving it with cli-verify

`cli-verify drive auth-context --bin "$HYPERTASK_BIN" --stub --out "$EVIDENCE_DIR"` drives status with no token, a refused token and the stub token, then `context --json`, and checks that `configPath` sits in the temp `HOME` and no token reached disk. The login journeys below are by hand.


Preconditions:

- `export FEATURE=auth-context` before the first drive, so evidence lands in `$EVIDENCE_DIR/auth-context/`.
- A fresh `$VERIFY_HOME` with no `~/.hypertask/config.json`, confirmed by `scratch_config=none` in `doctor.txt`.
- For the approval journeys only, an artifact at 0.2.69 or later. Read `artifact_version` in `doctor.txt` first.

- **Status with no token.** Run `drive status-no-token status --json`. Exit 10, stdout parses as JSON with `authenticated` false, `status` equal to `missing_token`, `hasToken` false, and `configPath` inside `$VERIFY_HOME`. The stderr line starts with `hypertask: authentication token is missing`.
- **Malformed agent code.** Run `drive login-code-invalid login --code BAD`. Exit 2 and the first stderr line is `Use the five-minute code shown at https://app.hypertask.ai/login/agent`. Nothing is written under `$VERIFY_HOME/.hypertask`.
- **Saved token.** Run `drive login-token-saved login --token fixture-token --api-url http://127.0.0.1:1/api`. Exit 0 and stdout is the object `{"success":true,"saved":true,"configPath":"~/.hypertask/config.json"}`. Then read `$VERIFY_HOME/.hypertask/config.json` and require `token` equal to `fixture-token` and `apiUrl` equal to `http://127.0.0.1:1/api`. The unreachable port proves the token is stored before any server check.
- **Status after the save.** Run `drive status-unverified status --json`. Exit 8, stdout has `hasToken` true and `status` equal to `unverified`, and stderr starts with `hypertask: could not reach http://127.0.0.1:1/api` (releases up to 0.2.72 say `the server returned a response the CLI could not use`). Exit 8 is the network-failure code: the token is on disk and the check could not reach anything.
- **Browser approval, loopback stub.** Run the repo's own stub, which starts an approval server on `127.0.0.1`, drives `login` in four modes (json approved, human approved, denied, expired) and asserts the approval link is printed before the first poll:

  ```bash
  cd "$REPO" && python3 -c 'import sys; sys.path.insert(0, "scripts"); from headless_login_test import test_headless_login; print("headless login passed:", test_headless_login(sys.argv[1]))' "$HYPERTASK_BIN" | tee "$EVIDENCE_DIR/auth-context/headless-login.txt"
  ```

  A pass prints `headless login passed: 4` and exits 0. A denied or expired approval must exit 10 with the credential file unchanged; the stub asserts that too.
- **Proof.** Keep `status-no-token.stdout`, `login-token-saved.stdout`, the copied `config.json` and `headless-login.txt`. The stub is the only evidence that counts for the approval link, because it is the only path that drives a real approval without a person.

## Gotchas

- `status --json` writes its JSON to stdout and still exits nonzero: 10 for a missing or refused token, 8 when the API cannot be reached. The same object, piped or with `--json`, also carries `success`, `error`, `kind` and `exitCode`. Reading the JSON without the exit code hides a failed login.
- `login --token` stores the token even when the API is unreachable, and still exits 0. That is deliberate; only `hypertask status` confirms the credential works.
- `login --json` on 0.2.68 exits 2, because that build has no device flow. Check `artifact_version` before calling it a regression.
- The stub sleeps about ten seconds across its four modes, because it asserts the real poll interval. Give it a timeout of 120 seconds.
- The default `clientName` is the host name trimmed to 60 characters. On a host with a long or non-printable name the stub's hostname assertion fails, which is a stub limitation, not a CLI bug. Pass `--name` in a manual drive instead.
- cli-verify passes tokens only through `HYPERTASKS_JWT_TOKEN`, never argv, so no token appears in a saved command line. It does not drive `token refresh`: on a live API that rotates the credential.
- Releases up to 0.2.74 use the old codes: 2 for a missing token, 4 for a refused or unverified one.
- Never paste a real token into `$EVIDENCE_DIR`. Only the fixture token belongs in evidence.
