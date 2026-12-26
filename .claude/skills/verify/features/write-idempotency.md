# Write idempotency

An agent whose `task create` timed out runs it again with the same `--idempotency-key` and gets the original ticket, not a second one.

## Sub-features

- `replay` returns the first task, marked `idempotent_replayed`, when the key and the input repeat.
- `one-task` leaves one task with that title on the board.
- `cleanup` deletes the temporary task and proves it is gone.

## How to get to it (user POV)

- Run `hypertask task create --project <id> --title <title> --idempotency-key <key>` twice with the same input.

## Driving it with cli-verify

`cli-verify drive write-idempotency --bin "$HYPERTASK_BIN" --out "$EVIDENCE_DIR"` runs against a loopback server. Add `--api-url https://api.hypertask.ai/api` to run it on QA Sandbox board 7049, or `--board <id>` for another sandbox board.

Preconditions: none for the stub. A live run needs `HYPERTASK_QA_TOKEN` for an agent that can write to the sandbox board.

- **Replay.** `first-create` and `repeated-create` must exit 0 with the same task id, and the second reply must have `idempotent_replayed: true`.
- **One task.** `board-holds-one-task` must list exactly one task with the title.
- **Cleanup.** `delete-<id>` must succeed. `gone-<id>` must exit 4 or return the task with status `Deleted`. `board-holds-no-task` must find no task with the title.
- **Proof.** Keep `$EVIDENCE_DIR/write-idempotency.json`. `data.taskIds` names the task that was created and deleted.

## Gotchas

- Boards 15 and 4060 exit 2 before any request.
- The input is part of the replay key. The same key with another title creates a second task.
- Cleanup also deletes tasks found by title, so a create whose reply was lost is still removed.
- If a `gone-<id>` step fails, delete that task by hand.
- `task delete` does not exist. The drive deletes with `raw POST /mcp/tasks/delete`.
