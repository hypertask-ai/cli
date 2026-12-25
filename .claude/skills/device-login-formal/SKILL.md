---
name: device-login-formal
description: "Model-check the two-thread job behind device login: RequestJob and boundedRequest in the Zig CLI, removed in 0.2.72. Use for /device-login-formal, 'recheck the double free model', or before adding a worker thread to rust/crates/ht-cli/src/commands/device_login.rs."
---

# Device login formal verification

**This model describes the Zig CLI, which was removed in 0.2.72.** The Zig file and line references below resolve at commit `c53908b`. A passing run says nothing about the Rust CLI. Rust device login (`rust/crates/ht-cli/src/commands/device_login.rs`) has no worker thread and no manual free: it sends each request on the calling thread through `send_once` with a timeout, and the workspace forbids `unsafe`. Write a new model before giving that code a second thread.

In the Zig CLI, device login starts a worker thread for one heap-allocated `RequestJob` and waits on its semaphore with a timeout. Exactly one of the two threads must free that job, and neither may touch it afterwards. A mistake there is a double free or a use after free that shows up only under a timeout, which is the case a test almost never reproduces. TLC walks every interleaving of both threads in a small model and names the shortest order that breaks a property.

## Run

```sh
node scripts/formal-verification/run.mjs                       # every check
node scripts/formal-verification/run.mjs device-login-request   # the last Zig code
node scripts/formal-verification/run.mjs device-login-request-double-free  # the broken handoff
```

Exit 0 means every property matches its record in `verification/formal/checks.json`. Exit 1 prints the property that changed and its counterexample. Exit 2 means an unknown check name. The whole run takes about six seconds.

The tool is TLC 1.7.4, pinned by sha256 in `verification/formal/checks.json`. The first run uses `~/.cache/hypertask-tlc/tla2tools-1.7.4.jar` when that file already matches the digest, then `TLA2TOOLS` if you set it to a jar, and otherwise downloads the pinned jar into the cache. `JAVA` picks the runtime, which must be Java 11 or later. Nothing else is installed and no package manager is touched.

Why a model checker and not a test: the property is about the order of two threads' steps, every order has to hold, and the code has no seam that lets a test drive one order on purpose. The model is 120 lines and the run is a single command, so the next agent will actually rerun it.

## Read a result with the statechart skill

Read every result, pass or fail, with the pstack `/statechart` skill. It turns a violated property into the shortest path in plain words, and draws the whole machine when nothing breaks. Copy none of its commands, options or paths into this file: they change between releases.

## What is verified

| Check | Model | Config | Covers | Confirmed against |
|---|---|---|---|---|
| `device-login-request` | `verification/formal/device-login/DeviceLoginRequest.tla` | `DeviceLoginRequest.cfg` | Historical Zig two-thread `RequestJob`/`boundedRequest` and `browserPost` (replaced by single-threaded `#![forbid(unsafe_code)]` `rust/crates/ht-cli/src/commands/device_login.rs` and `rust/crates/ht-cli/src/commands/auth.rs`) | commit `f337d03` |
| `device-login-request-double-free` | same model | `BugDoubleFree.cfg` | the same code without the atomic handoff: both threads free the job | commit `f337d03` |

| Property | State | In plain words |
|---|---|---|
| `NoDoubleFree` | holds | The job is freed at most once. |
| `NoUseAfterFree` | holds | No thread reads or writes a job field, or posts or waits on `job.done`, after the job is freed. |
| `NoLeakOnTermination` | holds | A run where both threads finished freed the job exactly once, so it neither leaks nor loses the free. |

Each model action is one step of the real code:

| Action | Code |
|---|---|
| `WorkerPerform` | `RequestJob.perform`: builds the headers and stores `job.response` or `job.failure` |
| `WorkerSwapCompleted` | `job.state.swap(.completed, .acq_rel)` in `RequestJob.run`, then either `job.destroy()` and return, or `job.done.post()` |
| `CallerWaitOk` | `job.done.timedWait(timeout)` returning normally |
| `CallerTimeoutSwap` | the `catch` branch: `job.state.swap(.abandoned, .acq_rel)`, then `worker.detach()` and `error.DeviceLoginRequestTimeout` when the previous value was `.running`, else fall through to `worker.join()` |
| `CallerJoinAndDestroy` | `worker.join()`, then `defer job.destroy()` after copying `job.failure` and `job.response` |
| `Done` | both threads finished; keeps the final state from being reported as a deadlock |

`AtomicSwapGuard` is the one behaviour switch. With it `TRUE` the swap is one indivisible step, which is what `std.atomic.Value.swap` gives the real code. With it `FALSE` each thread decides on its own to free the job, which is the code without that handoff.

## What the broken variant proves

`BugDoubleFree.cfg` sets `AtomicSwapGuard = FALSE` and the check requires it to fail, so the properties are known to be able to fail on this model. It reports two violations with these counterexamples:

- `NoUseAfterFree` fails at `CallerTimeoutSwap` then `WorkerPerform`. The caller's wait times out, it frees the job, and the worker then reads `job.url` and `job.method` to send the request. That is a read of freed heap.
- `NoDoubleFree` fails at `WorkerPerform` then `CallerTimeoutSwap` then `WorkerSwapCompleted`. The worker runs the request, the caller's wait times out and frees the job, then the worker swaps the state, sees `.abandoned` and frees the same job again.

Both are what the atomic swap prevents: the value returned by `swap` is the only evidence either thread has about who owns the free, so a version that decides without it frees twice.

The shipped-code check has also been seen to fail on its own config. A scratch edit to `CallerTimeoutSwap` that freed the job on the timeout-win branch as well made all three properties fail under `DeviceLoginRequest.cfg`; the edit was reverted and the run went back to green. Both proofs are recorded here so the next agent does not have to redo them to trust the check.

## Bounds and assumptions

- One job, one worker thread, one caller. The caller runs `timedWait` once, so a retry loop around `boundedRequest` is outside the model.
- `job.done` holds at most one permit, because `post` runs at most once per job.
- The worker's HTTP request is one indivisible step. The model does not order the send against the caller's wait, because `perform` touches the job only through fields that `create` allocated.
- The four state values are the three from `RequestJob.State` plus their transition, and `destroyCount` stops at 2 because that is the smallest number that shows a double free.
- The caller reads `job.failure` and `job.response` inside `CallerJoinAndDestroy`, before the free, which matches the `defer`.
- Memory ordering, the real allocator, and `std.Thread.Semaphore`'s own implementation are assumed correct. TLC checks the protocol between the threads, not the standard library.

## What is not covered

- `acknowledge` and its three retries, and `login` in `rust/crates/ht-cli/src/commands/device_login.rs`.
- `BrowserPoll.accept`, the poll loop's interval growth and its 300 second deadline in `rust/crates/ht-cli/src/commands/auth.rs`, and every branch of the status codes. Those are sequential, and `scripts/headless_login_test.py` drives them against a loopback server.
- Single-threaded login guide requests in `rust/crates/ht-cli/src/commands/auth.rs` (the former Zig `LoginGuideJob` thread was eliminated in Rust).
- The real HTTP client, DNS, TLS and timeouts inside `http.send`.
- Anything about tokens: expiry, refresh, revocation, and what the server stores.

## When a covered file changes

1. Run `node scripts/formal-verification/run.mjs` before reading the diff, so you know the starting state.
2. Decide whether the changed steps still match the model: a step that became two actions, a branch that moved, a state value that gained a case. Update the model from the code, never from the result.
3. If a property that held now fails, the code is the problem, not the model. Report the finding with its counterexample and leave the property alone.
4. Move `Confirmed against` above to the new commit only after you have confirmed the model describes the code at that commit.
5. A new property means an `INVARIANT` in the `.tla` file, a name and an `expect` in `verification/formal/checks.json`, and a `.cfg` that keeps `SPECIFICATION` and `CONSTANTS` only.

CI does not run this check.

`/maintain-formal-verification-skill` is the pstack loop for the merges that skipped this skill.
