# Tasks and comments

An agent that has a token spends most of its life reading a board: what the columns are, what sits in them, what one ticket says. These reads must work with a token that cannot write, which is the only kind of token a verification run may hold.

## Sub-features

- `project-manifest` lists a board's ordered columns and the transition policy between them.
- `task-list` lists a board's tasks with a stable, machine-readable shape.
- `task-get` returns one ticket by ticket key or numeric board index.
- `task-search` finds tickets by keyword inside one board.
- `comment-list` returns a ticket's comments as a `comments` array.
- `read-only` proves every command in this file works with a token that has no write scope.

## How to get to it (user POV)

- Run `hypertask project manifest --project <id>`.
- Run `hypertask task list --project <id> --limit 5 --json`.
- Run `hypertask task get <TICKET> --json`, or `hypertask task get <index> --project <id> --json`.
- Run `hypertask task search "deploy" --project <id> --json`.

Requires artifact: 0.2.68 or later, and a read-only agent token.

## Driving it with cli-verify

`cli-verify drive tasks-comments --bin "$HYPERTASK_BIN" --stub --out "$EVIDENCE_DIR"` chains `project list` to the first board, `task list` to its first ticket, then `task get` and `comment list` on that ticket. With `--api-url https://api.hypertask.ai/api` and `HYPERTASK_QA_TOKEN` set, the same chain runs on the token's first board. The by-hand journeys follow.


Preconditions:

- `export FEATURE=tasks-comments` before the first drive, so evidence lands in `$EVIDENCE_DIR/tasks-comments/`.
- `HYPERTASK_QA_TOKEN` holds a read-only agent token for one board, and `QA_PROJECT` holds that board id. Take both from the shell environment, never from a file in `$EVIDENCE_DIR`.
- `QA_TICKET` holds one ticket key that exists on that board.
- The token cannot create, edit or comment. Confirm that once, in the write-refusal journey below, before trusting the rest of the run.

- **Manifest.** Run `env -i HOME="$VERIFY_HOME" PATH=/usr/bin:/bin HYPERTASK_NO_ERROR_REPORTS=1 HYPERTASK_NO_AUTO_UPDATE=1 "$HYPERTASK_BIN" project manifest --project "$QA_PROJECT" --token "$HYPERTASK_QA_TOKEN" --json`. Exit 0, and the JSON contains an ordered list of columns with names and at least one transition rule. Save it as `$EVIDENCE_DIR/tasks-comments/manifest.json`.
- **Task list.** Run the same shape with `task list --project "$QA_PROJECT" --limit 5 --json`. Exit 0, JSON is a list of at most five tasks, and every task carries an id, a ticket key and a section name. Every task's section must appear in `manifest.json`, which is what proves the two reads agree.
- **Rejected input.** Run the same shape with `task list --project "$QA_PROJECT" --limit abc`. Exit 2, stdout keeps the server's JSON, and the first stderr line is `hypertask: the server rejected the command input: ` followed by the reply's `detail`. Needs a build with HTPR-11017.
- **Task get.** Run `task get "$QA_TICKET" --json`. Exit 0 and the returned ticket key equals `QA_TICKET`. Run it once more with `--fields title,section` and require exactly those two keys, which proves projection is honoured.
- **Task search.** Run `task search "<a word from that ticket's title>" --project "$QA_PROJECT" --json`. Exit 0 and `"$QA_TICKET"` is in the results. Then search a nonsense word and require an empty list with exit 0, which is the empty state rather than an error.
- **Write refusal.** Run `comment add "$QA_TICKET" --text "verify-skill probe"` with the same token. It must fail with exit 5 and a message about access, and `comment list "$QA_TICKET" --json` afterwards must contain no `verify-skill probe`. This is the proof that the token is read-only, so a later surprise write is impossible.
- **Safe create retry.** Run `python3 scripts/idempotency_key_test.py "$HYPERTASK_BIN"` from the repository root. It never leaves `127.0.0.1`. It proves a retried `task create` or `comment add` saves one item, and that a failed one prints the key to reuse. `cli-verify drive fault-and-stress` covers the main cases in one step. Both require 0.2.73 or later.
- **Proof.** Keep `manifest.json`, the list JSON, the `task get` JSON, the search JSON, and the refusal's stderr and exit code.

## Gotchas

- `project manifest` accepts the board as `--project <id>` or as a positional id. Naming two different boards in one call is an error, and naming none is an error. Drive the flag form.
- `task list` without `--project` reads across boards the token can see, which breaks the "same board as the manifest" assertion. Always pass `--project`.
- A numeric reference is a board index by default. With `--project` set, it means that board's index. Two boards with the same number are different tickets, so assert on the ticket key, never on the index.
- `task list --human` output is a table and is not stable, and a terminal shows that table by default. Assert on `--json`, or on piped output, which is the same JSON. `python3 scripts/human_terminal_test.py "$HYPERTASK_BIN"` proves both modes on a pseudo-terminal; it requires a build with HTPR-10669.
- A refused write exits 5 and an expired credential exits 10. Releases up to 0.2.74 use 4 for both, so read the message there.
- Never run this journey with the fleet binary's saved token. The run must name `--token "$HYPERTASK_QA_TOKEN"` explicitly, because a stale saved token on the host would answer instead.
