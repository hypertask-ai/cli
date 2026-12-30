# hypertask, the native Hypertask CLI

`hypertask` implements the current Hypertask command catalog in Rust. It uses the same API routes and `~/.hypertask/config.json` as the Node implementation, while avoiding a Node startup for every command.

Ticket: https://app.hypertask.ai/detail/project-15/5726

## Command coverage

The embedded catalog contains **175 leaf commands**.

```bash
hypertask capabilities --json
```

`hypertask capabilities --check` compares that catalog with the commands the binary accepts, in both directions. It prints `{"ok":true,"drift":[]}`, or lists each difference and exits 1. `cargo test` runs the same check, so a new command, option, alias or argument needs its entry in `src/capabilities.json` before CI passes.

A person at a terminal gets aligned tables and plain text. Pipes, scripts and agents get the server's JSON, unchanged on success; see [Failure contract](#failure-contract) for errors. `--json` always prints JSON and `--human` always prints readable text, piped or not. The readable views leave out some fields and cut long titles; use `--json` for everything.

Known coding agents (Claude Code, Codex, Gemini, Antigravity, Cursor, or any tool that sets `AI_AGENT`) get JSON even on a terminal. Set `HYPERTASK_OUTPUT=json` to keep JSON on your own terminal. `raw`, `agent` and `messages` print JSON unless you pass `--human`. Colour appears only on a terminal, and `NO_COLOR=1` or `CLICOLOR=0` turns it off.

`hypertask create-board` is a shorthand for `hypertask project create-board` and accepts the same flags, manifest input, and help.

`hypertask activity add HTPR-1 --text "note"` opens or reuses your runtime agent run for that ticket and saves a thought there, without creating a comment or notifying anyone. `hypertask task agent-log HTPR-1` reads it back. Use `--body`, a positional note, or `--file` instead of `--text` if needed. `--json` returns the saved activity response; otherwise the command prints the saved-to-log line. For people, use `hypertask comment add` with `--kind question|qa|done`; an audience-less comment is still refused. Agent log notes do not accept `--kind`, attachments, or AI rewrites.

`hypertask label` is the same command as `hypertask labels`, like every other root that accepts both forms, so `hypertask label list --project 15` prints JSON instead of an unknown-command list.

`hypertask ticket` is the same command as `hypertask task`, so `hypertask ticket get HTPR-1` reads a ticket instead of answering `unknown command: ticket` with the whole command list.

`hypertask task view` is an alias for `hypertask task get`, next to `task show`. A wrong command is answered as a command: `hypertask task lst HTPR-1 --project 15` prints `unknown command: lst` and `Did you mean 'hypertask task list'?`, instead of blaming the flag that followed it.

A guess from the wrong command says where the work lives: `hypertask task comments 44` prints `unknown command: comments` and `a ticket's comments are read with: hypertask comment list <ticket>`. `doctor`, `auth status`, `boards list`, `task delete` and `task archive` name the right command too. A wrong command with no close match lists the commands that do exist, and `--json` always includes that list.

Help names where a topic's help lives. `hypertask help task`, `hypertask --help task`, `hypertask task --help` and `hypertask task help` all print that command's page, and the task page says a ticket's comments are read with `hypertask comment list <ticket>`. `hypertask help features` keeps its own command, `hypertask task delete --help` explains how to delete a ticket with `hypertask task update <id> --status Deleted`, and any other topic with no command path exits 2 and points to the closest command, or to `hypertask capabilities --json`. `hypertask help` with no topic prints the top-level page, which lists every command by group with a one-line description.

## Shell completion

`hypertask completion bash|zsh|fish|powershell` prints a completion script for commands, subcommands and options. It needs no login. Load it from the shell's startup file:

```bash
source <(hypertask completion bash)     # ~/.bashrc
source <(hypertask completion zsh)      # ~/.zshrc, after compinit
hypertask completion fish | source      # ~/.config/fish/config.fish
```

In PowerShell, add this line to `$PROFILE`:

```powershell
hypertask completion powershell | Out-String | Invoke-Expression
```

## Failure contract

A command exits `0` only when it did what its arguments requested. Every failure except a helper write refusal prints what happened and one `Next:` action. Invalid finite values also list the accepted values.

Exit codes are stable:

| Code | `kind` | Meaning |
| --- | --- | --- |
| `0` | | success |
| `1` | `unexpected` | unexpected runtime failure, such as a crash |
| `2` | `usage` | missing or invalid input, an unknown command or flag, or input the server rejected (`400`, `422`) |
| `3` | `refused` | helpers are refused board writes; report changes to your runner instead |
| `4` | `not_found` | the task, board or other item does not exist (`404`) |
| `5` | `permission` | this login may not do that, or may not see that board (`403`) |
| `6` | `rate_limited` | still rate limited after the automatic retries (`429`) |
| `7` | `server` | the server failed (`5xx`), refused the request for another reason, or sent a reply the CLI could not use |
| `8` | `network` | the server could not be reached, or the connection dropped |
| `9` | `config` | a local file, setting or system resource could not be used |
| `10` | `auth` | the token is missing, invalid, expired or revoked (`401`), or a sign-in was declined |

Output cut short by a closed pipe, as `| head` does, exits `141`. Up to 0.2.74 an unknown command exited `1`, a missing token `2`, network and local failures `1`, and every server failure `4`.

With `--json` or in a pipe, a failure prints one JSON object on stdout, even when the command line itself is wrong:

```json
{"success":false,"error":"unknown option: --bogus\naccepted flags: ...","kind":"usage","exitCode":2}
```

When the server sent a JSON object, its other fields, such as `reason`, stay in that object. The readable text and the `Next:` line still go to stderr. A pipe gets the same object as `--json`. A refused helper write (exit `3`) prints JSON only with `--json`. A person at a terminal, or `--human`, gets the server's words on stderr and no JSON. `chat listen` and `login` print progress first, so read the last line there.

A crash prints only the command name and the CLI version, never arguments, tokens or ticket text, and exits `1`.

### Rate limits

The CLI repeats any command the server answers with `429`, up to three times. It waits as long as `Retry-After` asks, at most 65 seconds, or 5 seconds when the header is missing. It adds up to one second at random so parallel commands do not all return together. A command that stays limited can take over three minutes before it exits `6`.

### Previewing a create

`hypertask task create ... --dry-run` has the server check the input and return what it would create under `would`. It creates no task and uploads no attachments.

### Retrying a create

Commands that create a ticket or a comment (`task create`, `comment add`, `activity add`, `agent say`, `ai write`) send an `Idempotency-Key` header, and so do `project create-board`, `pages create`, `report create`, `chat reply`, `time start`, `time log`, `webhook configure`, `admin keys create`, attachment uploads, and creates of skills, views, labels, sections, custom fields, drafts and decisions. `admin agents create`, `agents create`, `agents setup`, `admin tokens mint` and `skills import` do not, because the server does not accept a key there. The server answers a repeated key with the first result for 24 hours. The CLI repeats a create that has a key on its own after a dropped connection, a `429`, or a `502` to `504`, always with the same key. If `task create`, `comment add` or `activity add` still fails that way, the `Next:` line names the key: run the same command again with `--idempotency-key <key>`. The input must be unchanged, because the server matches the key and the content together. `comment add --improve` writes new text on each run, so check `hypertask comment list <ticket>` before you repeat it.

## Release notes: native 0.2.68

- A wrong command no longer claims the program is missing. `hypertask task comments HTPR-1` still prints `unknown command: comments`, the commands that exist, and `a ticket's comments are read with: hypertask comment list <ticket>`, but the closing line is now `hypertask: that command does not exist` instead of `hypertask: command not found`, which read as if `hypertask` were not installed (HTPR-9096).

## Release notes: native 0.2.67

- `hypertask activity add HTPR-1 --text "note"` saves the note to the ticket's runtime agent run and prints the saved-to-log line. Before this release the audience rule refused the same note with `missing_field kind` and told the agent to run the command it had just run. No comment is created and nobody is notified, `task agent-log` still reads the note back, and a `comment add` with no kind is still refused (HTPR-9068).

## Release notes: native 0.2.66

- `hypertask task help` prints the task page instead of `unknown command: help`, like `hypertask task --help`, and that page says `a ticket's comments are read with: hypertask comment list <ticket>`, so an agent reading a ticket finds its comments without guessing a second command root. A `help` word under a command with no subcommands stays an argument, so `hypertask search help` still searches (HTPR-9060).

## Release notes: native 0.2.63

- `hypertask search --query "free text"` now runs the search that the help always listed. The positional form, `hypertask search "free text"`, still works, and the help shows the query as optional (HTPR-8869).

## Release notes: native 0.2.62

- `task link --type` help now lists the three relation types, `RelatedTo` (the default), `BlockedBy` and `BlockedTo`, so an agent stops guessing a value that the server rejects (HTPR-8779).

## Release notes: native 0.2.61

- `project github 15` accepts the board as a positional argument again; 0.2.60 refused it with "unexpected argument: 15" (HTPR-8951).

## Release notes: native 0.2.60

- `project github <board>` lists the GitHub repositories connected to a board, and `project github <board> set --repository-ids 123,456` replaces them. The current settings version is read first, so one command is enough. Board admins only (HTPR-8951).

## Release notes: native 0.2.59

- A pool runner started by `fleet/runner` as `hax` in print mode, with or without `timeout` in between, may write to the board. A `hax` print-mode process that runner starts, and any `hax` print-mode process outside `fleet/runner`, still cannot (HYCI-210).

## Release notes: native 0.2.58

- `task update --assignee` accepts an agent display name such as `"Runner 4"` and resolves it on the ticket's board, instead of failing with `invalid integer` (HTPR-8776).

## Release notes: native 0.2.57

- `comment add` accepts comment HTML as an optional positional after the ticket, matching `--text` / `--body` (HTPR-8764).

## Release notes: native 0.2.52

- `task assign` and `task unassign` take `--agent <name|id>`, so an agent assigns itself by the name it knows: `hypertask task assign HTPR-8538 --agent "Runner 3"` resolves that display name on the ticket's own board and sends its agent id. `me` is the calling agent, the same request as `--self`. An unknown, duplicated or person name is refused before anything is written (HTPR-8538).

## Release notes: native 0.2.51

- `--ticket` is the same flag as `--task` on `task get`, `comment list` and `comment add`, so an agent that names a ticket with `--ticket HTPR-1` reaches it instead of `unknown option: --ticket`. `--task` works unchanged, the positional still wins, and the missing-argument line names both (HTPR-8539).

## Release notes: native 0.2.50

- `task get` accepts `--fields <names>`, the same projection `task list` takes: `hypertask task get HTPR-8535 --fields title,section` answers only those two keys instead of the whole ticket with its description and comments. A read with no `--fields` is unchanged (HTPR-8535).

## Release notes: native 0.2.49

- A write refuses a bare number with no `--project` instead of writing to another board's ticket: `activity add 1172` and `comment add 1172` answer `nothing was written: 1172 is task id 1172: HTPR-481 on Hypertask` and ask for the ticket number or `id:1172`, so a note lands on the ticket you named or nowhere. Reads still name the ticket and continue. `--project`, ticket keys and `id:<n>` write as before (HTPR-8537).

## Release notes: native 0.2.48

- `task list` accepts `--assignee`, the name every other task command already uses for the same filter, so an agent that guesses `--assignee 6` gets that person's tasks instead of `unknown option`. `--assigned-to` works unchanged (HTPR-8518).

## Release notes: native 0.2.47

- `task get` and `comment add` take the ticket as `--task <id-or-ticket>`, as `comment list` already did, so one ticket has one name on all three commands. The positional still wins when both are given (HTPR-8509).

## Release notes: native 0.2.46

- A stray value after a type flag is refused with the options that would have taken it, so `hypertask pages append 265 --markdown "$(cat file.md)"` answers `options that take a value: --content <content>, --markdown-file <path>, ...` instead of only `accepted arguments: id` (HTPR-8401).

## Release notes: native 0.2.45

- `hypertask ticket` is the same command as `hypertask task`, so `hypertask ticket get HTPR-1`, `hypertask ticket list --project 15` and `hypertask help ticket get` work the way an agent that says "ticket" expects instead of answering `unknown command: ticket` with the whole command list (HTPR-8503).
- `hypertask help <command path>` prints that command's own page, the same page as `<command path> --help`, so a help request no longer answers `unknown command: feedback` with `valid commands: features`. `hypertask help` with no topic prints the top-level page, which now ends with the list of commands (HTPR-8495).

## Release notes: native 0.2.43

- `task move` takes the destination section as its second argument, so `hypertask task move HTPR-8388 "Flag: Everyone"` works like `agent move` instead of refusing the section and listing no working form (HTPR-8388).

## Release notes: native 0.2.40

- `hypertask feedback list` no longer files a junk ticket: a listing word (`list`, `ls`, `show`, `get`, `status`) is refused before the request, and the error names `hypertask task list --project 15 --label ai-feedback` as the way to read filed feedback (HTPR-8432).

- `task get 8288` names the flags that reach the ticket when a bare number is no task id, instead of only `Task not found or access denied`, so a ticket number no longer needs `--project` guessed (HTPR-8288).
- Every `task` subcommand that takes a ticket now accepts `--project <id>`, so `relations`, `related`, `description-history`, `description-restore`, `link`, `unlink`, `assign` and `move-to-inbox` read the ticket a board index names instead of refusing the flag (HTPR-8409).

## Release notes: native 0.2.39

- `comment list` names the ticket and board a bare number read landed on, and `comment add` names it before the write, so `--task 908` no longer reads or writes another board's ticket in silence (HTPR-8483).

## Release notes: native 0.2.38

- `hypertask --help features` reaches its topic instead of `unknown command: features`, and any other topic with no command path names `hypertask capabilities --json` (HTPR-8434).

## Release notes: native 0.2.37

- `pages create` takes `--project <id>`, so an agent that types the flag from `task` and `pages list` gets the ticket on the board it named instead of `unknown option --project` (HTPR-8474).

## Release notes: native 0.2.37

- `hypertask --help features` now reaches its topic instead of `unknown command: features`. 0.2.36 answered a help topic only after the command path was accepted, so a topic that is not a command never got that far (HTPR-8434).

## Release notes: native 0.2.36

- Asking for help on a topic no longer says the command is missing: `hypertask --help features` answers `live product features: hypertask help features`, and any other topic with no command path names `hypertask capabilities --json` (HTPR-8434).
- A board read answers with the word for a column and names `hypertask section list`, instead of `unknown command: board` (HTPR-8462).

## Release notes: native 0.2.35

- `hypertask task comments 44` now answers with where a ticket's comments are read (`hypertask comment list <ticket>`) next to `unknown command: comments`, instead of leaving an agent to guess which root owns comments (HTPR-8433).

## Release notes: native 0.2.34

- `comment list` takes the ticket as `--task <id-or-ticket>` as well as the positional, so the flag agents already type on `pages` and `task update` works here too; the positional wins when both are given, and the missing-identifier error now names both forms (HTPR-8438).

## Release notes: native 0.2.33

- `hypertask label` is the same command as `hypertask labels`, so `hypertask label list --project 15 --json` prints JSON instead of an unknown-command list (HTPR-8351).
- `task get` reads the tasks array, so a bare number names the ticket it landed on (HTPR-8423).

## Release notes: native 0.2.32

- This release also carries the 0.2.31 change: `task get` names the ticket and board a bare number landed on (HTPR-8423).

## Release notes: native 0.2.31

- `task get` names the ticket and board a bare number landed on, so a number read on another board is visible instead of silent (HTPR-8423).

## Release notes: native 0.2.30

- A wrong command is answered as a command: `task lst HTPR-1 --project 15` says `unknown command: lst` with the real commands and `did you mean: list`, instead of blaming the flag that followed it. `task view` is an alias of `task get`, next to `task show` (HTPR-8379).
- `task waiting-on <ticket> --user none` and `task blocker-comment <ticket> --comment-id none` take `--reason <text>` and send it, so an agent can clear a blocker the way the server asks: with a reason of 500 characters or fewer. The flag is refused on the paths that do not clear a blocker (HTPR-8424).

## Release notes: native 0.2.29

- A bare number with no `--project` is still the internal task id, and the command now names the ticket and board it landed on, so a number read on another board is visible instead of silent (HTPR-8423).


## Release notes: native 0.2.28

- `pages create`, `pages update` and `pages append` read page content from a file with `--content-file <path>` or `--html-file <path>`, so an HTML report bigger than one command-line string can be published. `--html-file` marks the page content type `html` (HTPR-8311).

## Release notes: native 0.2.27

- `task agent-log` and `task move` accept `--project <board id>`, so a bare number reads or moves the ticket on the board you name instead of another board's task with that ID (HTPR-8336).
- New `chat listen` and `chat reply`, so an agent can attach to in-app chat (HTPR-7742).
- An unknown command now names the closest real command (HTPR-8206).
- Clearing the waiting person clears the comment marker.
- Mark or clear blocking comments with `task blocker-comment`.
- Fleet updates follow the GitHub release. npm stays unchanged.

## Release notes: native 0.2.26 / npm 2.0.13

- New `task waiting-on <ticket> --user <id|agent|me|none>` sets or clears who a ticket is blocked by, with the same checks as the app's Blocked by person (HTPR-7723). An agent id waits on that agent (HTPR-8917).
- npm `@hypertask/hypertask_cli@2.0.13` installs native `0.2.26`. Release the `v0.2.26` binaries before the separate owner-approved npm publish. GitHub release notes are generated from commits; this repository has no separate changelog.

## Reading comments and activity

```bash
hypertask --json comment list HTPR-7546 --include-activity --limit 5
hypertask --json comment list --task HTPR-7546 --project 15
```

Activity is opt-in; omit `--include-activity` to read comments only. The ticket is either the positional argument or `--task`; the positional wins when both are given. Unrecognized options are rejected before authentication or HTTP requests.

## Reading a ticket's agent log

```bash
hypertask tasks agent-log HTPR-7620
hypertask task agent-log 35007 --limit 100 --agent 11111111-1111-4111-8111-111111111111
hypertask task agent-log 1529 --project 2060
hypertask tasks agent-log HTPR-7620 --human
```

Reads `GET /api/mcp/tasks/{ticket-or-task-id}/agent-activity` without changing the ticket. Numeric identifiers are task IDs, not board indexes. Add `--project <board id>` to read a number as that board's index; the CLI resolves it there and reads the task it names. `task move` takes the same `--project`, so a bare board number moves the ticket on its own board instead of wherever that task ID lives. Returns `activities` newest first, including `agentName`, `type`, `text`, and `createdAt`. JSON is the default; `--human` uses the standard readable format. `--limit` defaults to 20 and must be an integer from 1 to 100; `--agent` filters by agent UUID (`agent_id`).

## Authentication

```bash
hypertask login --name 'Build agent'
hypertask login --code ABCD-2345
hypertask login --token '<jwt>'
hypertask status
hypertask logout
```

`hypertask login` prints one browser approval link and waits up to five minutes. Open the link on any device to approve sign-in. Use `--name` to name the agent, or let the CLI use its hostname. JSON mode prints an approval status immediately, followed by the saved-login result after approval. Use `--human` for a readable link and guide.

`hypertask login --code` signs an agent in with the five-minute code from https://app.hypertask.ai/login/agent. You approve that code in the browser before the agent receives its new board. A copied token still works: obtain a JWT in the Hypertask web app, then pass it to `login --token`. Saved user tokens refresh automatically during their final seven days, including legacy tokens issued before refresh support.

After saving the token, login shows your identity, starting board, and the server's suggested commands to try next (three commands on older servers). Use `hypertask login --token '<jwt>' --human` for a readable guide (the default in a terminal; JSON when piped). The optional guide waits at most about 1.5 seconds; if the server is unavailable, the token is still saved and login succeeds.

Token lookup supports `--token`, `HT_TOKEN`, `HYPERTASKS_JWT_TOKEN`, and `~/.hypertask/config.json`. API URL lookup supports `--api-url`, `HYPERTASKS_API_URL`, and the saved config.

Do not give users or agents the JWT signing secret. An operator-issued emergency token must have a unique `jti`, a bounded `exp`, the configured issuer in `iss`, and the `mcp-api` audience in `aud`.

## Polling addressed messages

`messages poll` reads the inbox stream for the authenticated identity. Agent tokens return only that agent's notifications. Save `next_cursor` and pass it back with `--since` to receive only newer notifications.

```bash
hypertask messages poll
hypertask messages poll --since 123
```

## Reacting to comments

Add or remove your own emoji reaction without posting another comment:

```bash
hypertask comment react 216402 --emoji '✅'
hypertask comment unreact 216402 --emoji '✅'
```

Both commands call `POST /api/mcp/comments/{comment_id}/reactions` with `{"emoji":"✅","active":true|false}`. The server derives the reacting user from the bearer token and checks access to the comment's board.

## Correcting time entries

Use a negative log to subtract minutes from your latest completed whole-minute entry for a task. An exact subtraction deletes that entry; ambiguous partial-minute and oversized corrections are rejected.

```bash
hypertask time log RINT-32 -30
hypertask time update 119 --minutes 25 --note "Corrected"
hypertask time delete 119
```

Entry IDs are available from `hypertask time report`. Its `--board` and `--user` take a numeric id (`--user` also takes `me`), and `--from` and `--to` take `YYYY-MM-DD` or an ISO 8601 timestamp; anything else exits `2` before a request is sent. `time edit` is an alias for `time update`.

Positive `time log` requests accept `--note <text>`, `--date <YYYY-MM-DD>` and
`--timezone-offset-minutes <n>` (the same local-date offset convention as
`time update`). Negative corrections do not accept these metadata flags.
Unknown time-command flags are rejected.

`time update` accepts any combination of `--minutes`, `--date` and `--note`;
at least one is required. Omitted fields are not sent, and `--note ""` clears
the note. A timezone offset alone is not a change.

```bash
hypertask --json time log RINT-86 30 --date 2026-09-30 --note "x"
hypertask time update 119 --note "Corrected"
hypertask time update 119 --date 2026-09-30 --timezone-offset-minutes -60
```

**Server compatibility:** the current MCP server's `/api/mcp/time/log` route
only reads task and minutes, ignoring note/date/timezone fields. Its
`/api/mcp/time/update` route accepts note/date/timezone fields but still requires
minutes (1–1440). The CLI sends the fields above, but creation metadata and
updates without minutes require server changes before they work end to end.
The server interprets dates at local noon and trims notes to 500 characters
(empty notes become null).

## Updating pages

`pages update` and `pages append` keep the existing page content type unless
`--canvas` (HTML canvas), `--html`, or `--markdown` is passed. The CLI omits
`content_type` when no type flag is given; `pages create` still defaults to Markdown.
`--markdown-file` reads content unchanged and does not select a content type.

```bash
hypertask pages update 265 --markdown-file report.html
hypertask pages update 265 --markdown-file report.html --canvas
hypertask pages update 265 --content "# Report" --markdown
```

This relies on the server preserving the existing type when `content_type` is
omitted. Servers that default omitted types to Markdown need a matching fix;
until then, pass `--canvas` explicitly when updating an HTML canvas page.

## Install

Linux and macOS customers can install the latest checksum-verified release:

```bash
curl -fsSL https://raw.githubusercontent.com/hypertask-ai/cli/main/scripts/install.sh | sh
hypertask --version
```

On Linux and macOS the CLI keeps itself current. When a server reply names a newer release, a command that has already printed its result starts `hypertask update` in the background, at most once every 24 hours. That update checks the published SHA-256 checksum before it replaces the program, prints nothing, and changes nothing when it fails. The time of the last attempt is in `~/.hypertask/last-auto-update-check`. Set `HYPERTASK_NO_AUTO_UPDATE=1` to turn it off, for example to pin a version. On Windows, download new releases yourself.

Windows x64 binaries are available from [GitHub Releases](https://github.com/hypertask-ai/cli/releases). The npm v2 installer source is under `npm/`; each release publishes it when the `NPM_TRUSTED_PUBLISHING` repository variable is `true` and the version in `npm/package.json` is new.

From 0.2.74, each release file has a GitHub build attestation. It proves that a workflow in this repository produced the file, which a checksum alone cannot. The installer does not check it. To check a downloaded file yourself with the GitHub CLI:

```bash
gh attestation verify hypertask-linux-x86_64 --repo hypertask-ai/cli
```

## Build from source

```bash
(cd rust && cargo build --release --locked)
./scripts/install-fleet.sh rust/target/release/hypertask
```

To move fleet install to a pull timer, run `bash scripts/fleet-pull-install.sh` as the VPS user (preview with `--dry-run`). It installs local copies of the pull script and existing installer, then enables `hypertask-fleet-pull.timer`: first check two minutes after boot, then every 15 minutes. The timer pulls the latest published release, checks its SHA-256 checksum and exact version, and records `installed-tag` and `installed-sha256` in `~/.local/state/hypertask-cli/`. Matching state and binary skip asset downloads. Failed updates preserve the installed copies. Updates follow releases, not merges to `main`.

The timer needs Bash, curl, jq, GNU coreutils, flock, and a running systemd user manager. Inspect it with `systemctl --user status hypertask-fleet-pull.timer` and `journalctl --user -u hypertask-fleet-pull.service`. The checksum is supplied by the same GitHub release as the binary. GitHub-hosted CI builds the static baseline x86_64 release binary and runs the isolated fleet installer and pull tests.

Tags matching `v*` build five customer binaries on native GitHub-hosted runners with `scripts/build-release.sh`, test the installers, attest the binaries and `checksums.txt`, and publish a GitHub release with SHA-256 checksums. `rust/rust-toolchain.toml` pins the Rust version for CI, releases and local builds.

## Agent usage

Use `hypertask` for board operations:

```bash
hypertask tasks get HTPR-5726
hypertask tasks get 5726 --project 15
hypertask tasks move HTPR-5726 --section "In Progress"
hypertask tasks move HTPR-5726 "In Progress"
hypertask task waiting-on HTPR-7723 --user me
hypertask task blocker-comment HTPR-7723 --comment-id 101
hypertask task waiting-on HTPR-7723 --user none --reason "Answered on the ticket"
hypertask comment add HTPR-5726 --text "<p>...</p>"

Bare comment text may also follow the ticket: `hypertask comment add HTPR-5726 "<p>...</p>"` (same as `--text` / `--body`).
hypertask agents update --id <agent-id> --name "Ops Script"
hypertask agents update --id <agent-id> --add-project 339
hypertask agents archive --id <agent-id>
hypertask agents delete --id <agent-id> --confirm
hypertask projects update <project-id> --title "New board title"
hypertask projects archive <project-id>
hypertask projects delete <project-id> --yes
hypertask search "query" --project 15
```

`task waiting-on <ticket> --user <id|agent|me|none>` sets the person or agent a ticket is blocked by. `me` uses the current user (not the agent); an agent id waits on that agent; `none` clears both the person and blocking comment. `tasks` is also accepted. Use `--project <id>` with a bare ticket number, or a numeric internal task ID without `--project`. `--json` and `--human` use the standard write-command output.

`task blocker-comment <ticket> --comment-id <id|none>` marks the blocking question. A new comment ID replaces the previous marker. `--comment-id none` removes only the comment marker, and `--reason <text>` says why. Neither operation changes the waiting person. Comments must belong to the same ticket. The server still enforces access and feature availability.

Runners: after handling an answer, run `vcc task waiting-on <ticket> --user none --reason "<why>"`. This clears both the name and red border. An agent must give a reason the server accepts (500 characters or fewer); a person clearing from the app does not need one. To mark the question, use `vcc task blocker-comment <ticket> --comment-id <comment-id>`. Clearing only the red border is `vcc task blocker-comment <ticket> --comment-id none --reason "<why>"`.

`comment add --kind question|qa|done` posts a question, QA result, or completion comment for people. Without `--kind`, no kind is sent; the server may save agent chatter to the agent log without notifying anyone. The CLI explains log routing, or returns the unchanged response with `--json`. `--attach` marks the create request with `has_attachments: true` so supporting servers keep it as a comment. If an older server still routes it to the log, requested attachments are not uploaded; use `--kind` to attach them to a comment.

`projects update` renames a board you can edit. `projects archive` is reversible with `--restore`. `projects delete` permanently deletes the board, its tasks, notifications, and memberships, so it refuses to run without `--yes`.

Board reads take the board as `--project <id>`, the same as the task commands, or as the positional id: `project manifest`, `project members`, `project sections`, `project labels`, `project playbook`, and `project instructions` all accept both. Naming a different board twice is an error, and naming none is an error.


Task identifiers come in four forms:

- `HTPR-5726` is the full ticket number and works anywhere.
- A bare `37799` is the internal task `id` from `tasks list` / JSON (`id: 37799`).
  The command names the ticket and board it landed on, so a number read on another
  board is visible instead of silent.
  With `--project`, the CLI also tries that number as the board index (`uniqueIndex`)
  and refuses to guess when both forms point at different tasks.
- `https://app.hypertask.ai/detail/project-15/5726` is a ticket link copied from the
  app. The board and the ticket number are read from the link, so a link pasted into
  any command that takes a ticket works like `5726 --project 15`. A `--project` that
  names a different board is an error.
- `id:37799` forces the internal task id.

Board-wide unassign:

```bash
hypertask tasks unassign --project 15 --assignee 6 --all
```

`--labels` replaces the ticket's whole label set. Repeatable means you can pass the
flag more than once in that one call, not that it appends to labels already on
the ticket. Use `--add-label` / `--remove-label` (or `--add-labels` /
`--remove-labels`) to keep the rest:

```bash
hypertask tasks update HTPR-5726 --labels CLI,BUG
hypertask tasks update HTPR-5726 --add-label QA
hypertask tasks update HTPR-5726 --remove-label BUG
hypertask tasks update HTPR-5726 --labels ""
hypertask tasks update HTPR-5726 --clear-labels
```

`--labels ""` and `--clear-labels` remove every label. Do not combine clearing
with nonempty `--labels`, `--add-label(s)`, or `--remove-label(s)`.

That snapshots Normal, Archive, and Deleted tasks assigned to that person, then
unassigns each one. The command exits nonzero if any task fails.

## Managed agent identity commands

The native CLI replaces the former `ht-agent` shell wrapper for agent-authored comments, assignment, lifecycle moves, handoffs, and durable polling:

```bash
export HT_AGENT_TOKEN='<managed-agent-token>'
export HT_AGENT_SLUG='dev-3'
export HT_AGENT_ID='<managed-agent-id>'
export HT_AGENT_NAME='Dev 3 (HT)'
export HT_AGENT_PROJECT_ID=15
export HT_AGENT_STATE_DIR="$HOME/.local/state/hypertask-dev-3/agent-cli"

hypertask agent say HTPR-5778 '<p>Working on it.</p>'
hypertask agent take HTPR-5778
hypertask agent move HTPR-5778 'In Progress'
hypertask agent poll
hypertask agent new-tickets --label Bug
hypertask agent join 15

hypertask agents webhook get --agent <agent-id>
hypertask agents webhook configure --agent <agent-id> --url https://agent.example/webhook --event chat.message --event comment.mention
hypertask agents webhook rotate-secret --agent <agent-id>
```

`--token`, `HT_TOKEN`, and `HYPERTASKS_JWT_TOKEN` are also accepted. Ticket capability environment variables are checked before any request. Without `HT_AGENT_STATE_DIR`, durable state is isolated by API endpoint, project, and agent identity. On first use, seen, ticket, and watermark files migrate from `~/.config/hypertask-agents/<slug>.*` when present.

`agent join <board>` adds the active agent to a board its human owner owns or administers, so an agent sets itself up on a new board without a person inviting it. `--project` and `--board` name the same board. A human login gets exit 2 and the `project invite` command to run instead.

## Local agent development loop

Run an agent handler on this machine, receive real webhooks, and re-send a run you already recorded. Both commands need the `htpr-6124-agent-dev-loop` flag switched on for the account that owns the agent.

```bash
export WEBHOOK_SECRET='<the secret hypertask webhook configure printed>'

# Borrow the agent's webhook for one session. Ctrl-C puts the old URL back.
hypertask agent dev --agent <agent-id> --port 3000

# Re-send one recorded run to the handler, signed the way the server signs.
hypertask agent replay <run-id> --url http://localhost:3000/
```

`agent dev` starts a `cloudflared` quick tunnel, or reuses your own public tunnel with `--tunnel-url https://...`. It saves the agent's previous webhook URL before changing anything and restores it on Ctrl-C, when the tunnel exits, or on the next `agent dev` after a crash. It restores only while the live URL is still the one it installed, so a change made elsewhere in the meantime is never overwritten.

The tunnel exposes the whole port, not just `--path`. Serve only the agent handler on it, never a general development server.

The webhook secret is read from `HYPERTASK_WEBHOOK_SECRET` or `WEBHOOK_SECRET` and never from an argument, because argv is readable by any process and lands in shell history. `agent replay` reads the agent's last 25 recorded deliveries; if a run reaches that edge it says so with `"partial": true` instead of pretending a suffix is the whole run.

Preview mode is an SDK option, not a CLI flag: set `dryRun: true` on `createAgent`, or run the handler with `HYPERTASK_DRY_RUN=1`, and every ticket write is printed and skipped.

## Pull request checks

Every pull request to `main` runs the Rust format, lint and unit tests, builds the static Linux release binary and the Windows binary, then runs installer tests, capability and architecture checks, and a live read-only contract check. The live check authenticates with `HYPERTASK_PARITY_TOKEN`, which must be a non-expiring agent JWT with read access to board 15 (`hypertask agents create --name 'CLI Live Parity' --project 15 --role read`). The repository's auto-merge evaluator merges eligible same-repository changes only after the current `test` check passes.

## Verification

```bash
(cd rust && cargo test --all-targets --locked)
python3 -m unittest scripts/parity_test_test.py
python3 scripts/parity_test.py --capabilities-only
python3 scripts/parity_test.py --architecture-only
python3 scripts/parity_test.py
```

`cargo test` runs the unit tests. It does not need a token or contact the live API. `--capabilities-only` checks that every command and option in `tests/golden/capability-contract.json` still exists. The final command also checks authentication sources, human output and error behavior, and compares the JSON shape of each live read with the server reply it came from.

The write check is opt-in. It creates one clearly named throwaway task on board 15, then comments on, moves, assigns, renames, and archives it. Cleanup retries the archive if an earlier command fails.

```bash
python3 scripts/parity_test.py --write --token "$HYPERTASKS_JWT_TOKEN"
```

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for bug reports, ideas, and our contribution policy.

### Blockers

`hypertask blockers` lists blockers waiting on the authenticated user. It is an alias for `hypertask inbox list --waiting-on me`. Use `--user <me|user-id>` to select a user (`--waiting-on` is also accepted), repeat `--project <id>` to filter boards, and use `--state waiting|answered|no-question` to filter by state.

JSON is returned unchanged by default (or with `--json`). Use `--human` for a compact tab-separated table when piped; a terminal shows the same rows lined up. Question and recommendation text is shortened; links remain complete. Use JSON for full text and all fields.

```bash
hypertask blockers --project 15 --project 16 --state waiting --human
hypertask inbox list --waiting-on 42 --json
```

### Recover a revoked login

`hypertask status` verifies the selected token with the server. A revoked or expired
login exits nonzero with `authenticated: false` and the server's reason. If the
server cannot be reached, status says `unverified`, not logged in. Status never
refreshes a token or changes your saved login.

An owner or a management key with write access can renew an **existing** agent:

```sh
read -rs HYPERTASK_MANAGEMENT_KEY
export HYPERTASK_MANAGEMENT_KEY
hypertask agents rotate-token --id <agent-id>
```

The variable keeps the owner's management key out of the process list and shell history.
A wrong board or missing membership is not a login problem, so do not rotate the token for it.

This shows the replacement token once and invalidates the old token. It preserves
the agent's identity and board grants. Never create a second identity to recover
access. On the affected machine, run `hypertask login --token <new-token>`, or
replace the environment/explicit token if that is how the session authenticates.
A revoked token cannot recover itself with `token refresh`.

Owners can also open https://app.hypertask.ai/agents to manage the same agent.
Run `hypertask update` to install the latest published release, or
`hypertask update --check` to only see whether there is one. The download must match
the release's SHA-256 checksum before it replaces the program, and a failed update
leaves the old one in place. On Windows it prints the download link instead. Your
login is never sent to GitHub.

- HTPR-8861 CLI: a revoked login looks fine and gives no next step — native 0.2.54
  verifies status and explains owner recovery.
- HTPR-8756 CLI: `hypertask context <ticket>` was rejected — native 0.2.55
  accepts the ticket and returns that ticket's context.
