# Boards and views

Before an agent touches a ticket it reads the board itself: its columns, their order and policy, the labels it may apply, and the saved views a person uses to slice it. These reads take the board as `--project <id>` and must work with a read-only token.

## Sub-features

- `manifest` returns a board's ordered columns and transition policy.
- `sections` lists a board's columns with ids.
- `labels` lists the labels defined on a board.
- `views` lists a board's saved views.

## How to get to it (user POV)

- Run `hypertask project list --json` and pick a board id.
- Run `hypertask project manifest --project <id> --json` and `hypertask project sections --project <id> --json`.
- Run `hypertask labels list --project <id> --json` and `hypertask view list --project <id> --json`.

## Driving it with cli-verify

`cli-verify drive boards-views --bin "$HYPERTASK_BIN" --stub --out "$EVIDENCE_DIR"` takes the first board from `project list`, then runs the four reads with `--project`. A pass means exit 0 and one JSON document on stdout for each, and in stub mode `stub_requests` in `boards-views.json` shows `GET /mcp/projects/4242/manifest`, `/sections`, `/labels` and `GET /mcp/view`. Live: add `--api-url https://api.hypertask.ai/api` with `HYPERTASK_QA_TOKEN` set; the first board that token sees is used.

## Gotchas

- The flag form `--project <id>` and the positional id are both accepted. Two different boards in one call is an error, and so is none. cli-verify drives the flag form.
- Saved views live at `/mcp/view`, singular, with `projectId` as the query key. A port that calls `/mcp/views` gets a 404 from the stub and fails the area.
- Live mode reads the token's first board, which may have no labels or views. An empty list with exit 0 is a pass; an error is not.
