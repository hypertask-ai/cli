# Faults and stress

Agents run many commands at once, so they hit rate limits, short outages and dropped connections. The CLI must absorb those, never save an item twice, and never tell someone to replace a working token because they typed the wrong board.

## Sub-features

- `rate-limit-burst` finishes 20 parallel reads through 429, 502 and 503 replies.
- `idempotent-create` retries `task create` and `comment add` with one `Idempotency-Key`, so one item is saved.
- `own-key` sends `--idempotency-key <key>` exactly as given.
- `wrong-board` answers a 403 without suggesting `rotate-token`.
- `exit-codes` gives each HTTP failure its own exit code and one JSON object.
- `skill-from-file` sends the exact text of the file named by `skills create --markdown`.

## How to get to it (user POV)

- Run many `hypertask task list` or `hypertask comment list` commands at the same time.
- Run `hypertask task create` or `hypertask comment add` on a bad connection, or rerun one with `--idempotency-key <key>`.
- Run `hypertask task list --project <a board you cannot see>`.
- Run `hypertask skills create --name <name> --markdown <file>`.

Requires artifact: a release after 0.2.74. No token.

## Driving it with cli-verify

`cli-verify drive fault-and-stress --bin "$HYPERTASK_BIN" --out "$EVIDENCE_DIR"` runs everything below against a loopback server and takes a few seconds.

Preconditions: none beyond the doctor. The drive uses its own stub token.

- **Burst.** Steps `burst-01` to `burst-20` start together. Each must exit 0, print one JSON document with the stub value, print one waiting notice per 429 and nothing else on stderr, and send exactly one request more than the faults scripted for it.
- **Retried creates.** The server saves the item, then drops the reply or answers 503. Each step must exit 0 with the same key on every request and one saved item. The `429-then-503` steps are limited first.
- **Own key.** Two runs with `--idempotency-key cli-verify-key`, the first through a 503, must send that key three times and save one item.
- **Wrong board.** `task list`, `project manifest` and `task create` on board 999999999 must exit 5 without `rotate-token`. The two reads must point at `hypertask project list`; the create must name the board and save nothing.
- **Exit codes.** Steps `http-401`, `http-403`, `http-404`, `http-429` and `http-500` must exit 10, 5, 4, 6 and 7, each with one JSON object on stdout whose `exitCode` matches.
- **Skill from a file.** The server must receive the file's exact text once.
- **Proof.** Keep `$EVIDENCE_DIR/fault-and-stress.json`. `data.burst.scripted_faults` counts the faults the burst was given, and `stub_requests` lists every request received.

## Gotchas

- The drive refuses `--api-url`, because it creates items.
- 0.2.72 fails this drive in every group. That is correct: the fixes shipped after it. 0.2.73 and 0.2.74 fail only the wrong-board and exit-code steps, because they use the old codes.
- The CLI repeats any command after at most three 429s. It repeats only a read or a keyed create after a 502 to 504 reply (twice) or a dropped connection (once). A 429 uses up the dropped-connection retry, so do not script a drop after one.
- Each 429 waits `Retry-After` seconds, at least 1 and at most 65, plus up to one random second. The notice shows the whole seconds only.
- Longer fault matrices live in `scripts/rate_limit_stress_test.py`, `scripts/idempotency_key_test.py` and `scripts/http_retry_test.py`.
