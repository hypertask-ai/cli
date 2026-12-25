-------------------------- MODULE DeviceLoginRequest --------------------------
\* Model of RequestJob and boundedRequest in src/commands/device_login.zig, removed in 0.2.72 (last at c53908b).
\* Two threads own one heap job. The atomic swap of job.state is the only
\* handoff: whoever sees the value it wants owns the free, and nobody touches
\* the job after a free.
EXTENDS Naturals

CONSTANT AtomicSwapGuard
\* TRUE: the swap in RequestJob.run and boundedRequest is one indivisible step,
\* which is what std.atomic.Value.swap gives the real code.
\* FALSE: no handoff, so each thread decides on its own to free the job.

VARIABLES
    state,          \* job.state: std.atomic.Value(RequestJob.State)
    done,           \* job.done: std.Thread.Semaphore count, 0 or 1
    workerPc,       \* RequestJob.run: interface, then state swap, then post
    callerPc,       \* boundedRequest: timedWait, then swap, then join
    destroyCount,   \* calls to RequestJob.destroy
    usedAfterFree,  \* a thread read or wrote a job field after destroyCount > 0
    threadDetached  \* worker.detach() ran, so nobody joins the thread

vars == <<state, done, workerPc, callerPc, destroyCount, usedAfterFree,
        threadDetached>>

TypeOK ==
    /\ state \in {"running", "completed", "abandoned"}
    /\ done \in {0, 1}
    /\ workerPc \in {"start", "performed", "done"}
    /\ callerPc \in {"wait", "wait-ok", "timed-out", "done"}
    /\ destroyCount \in {0, 1, 2}
    /\ usedAfterFree \in BOOLEAN
    /\ threadDetached \in BOOLEAN

Init ==
    /\ state = "running"
    /\ done = 0
    /\ workerPc = "start"
    /\ callerPc = "wait"
    /\ destroyCount = 0
    /\ usedAfterFree = FALSE
    /\ threadDetached = FALSE

\* RequestJob.run: job.perform() sends the HTTP request and writes
\* job.response or job.failure. It touches job fields, so it is a use after
\* free when the caller already freed the job.
WorkerPerform ==
    /\ workerPc = "start"
    /\ workerPc' = "performed"
    /\ usedAfterFree' = (usedAfterFree \/ (destroyCount > 0))
    /\ UNCHANGED <<state, done, callerPc, destroyCount, threadDetached>>

\* RequestJob.run: job.state.swap(.completed, .acq_rel). A previous value of
\* .abandoned means the caller gave the job away and returned, so the worker
\* frees it and returns without posting. Any other previous value means the
\* caller is still waiting or about to join, so the worker posts job.done.
WorkerSwapCompleted ==
    /\ workerPc = "performed"
    /\ state' = "completed"
    /\ workerPc' = "done"
    /\ usedAfterFree' = (usedAfterFree \/ (destroyCount > 0))
    /\ UNCHANGED callerPc
    /\ UNCHANGED threadDetached
    /\ \/ /\ state = "abandoned"
          /\ destroyCount' = destroyCount + 1
          /\ UNCHANGED done
       \/ /\ state /= "abandoned"
          /\ done' = 1
          /\ UNCHANGED destroyCount

\* boundedRequest: job.done.timedWait(timeout) returned, so the caller falls
\* through to worker.join() and then frees the job.
CallerWaitOk ==
    /\ callerPc = "wait"
    /\ done = 1
    /\ done' = 0
    /\ callerPc' = "wait-ok"
    /\ usedAfterFree' = (usedAfterFree \/ (destroyCount > 0))
    /\ UNCHANGED <<state, workerPc, destroyCount, threadDetached>>

\* boundedRequest: the wait timed out. With the atomic swap, a previous value
\* of .running means the caller won the handoff: it detaches the thread and
\* returns the timeout error without freeing. Any other previous value means
\* the worker already committed to finishing, so the caller joins it. Both
\* branches store .abandoned, which is what swap does either way.
CallerTimeoutSwap ==
    /\ callerPc = "wait"
    /\ done = 0
    /\ state' = "abandoned"
    /\ usedAfterFree' = (usedAfterFree \/ (destroyCount > 0))
    /\ UNCHANGED <<done, workerPc>>
    /\ IF AtomicSwapGuard
         THEN IF state = "running"
                THEN /\ callerPc' = "done"
                     /\ threadDetached' = TRUE
                     /\ UNCHANGED destroyCount
                ELSE /\ callerPc' = "timed-out"
                     /\ UNCHANGED <<destroyCount, threadDetached>>
         ELSE /\ callerPc' = "done"
              /\ destroyCount' = destroyCount + 1
              /\ UNCHANGED threadDetached

\* boundedRequest: worker.join() returned, then defer job.destroy() runs after
\* the caller copies job.failure and job.response.
CallerJoinAndDestroy ==
    /\ workerPc = "done"
    /\ callerPc \in {"wait-ok", "timed-out"}
    /\ destroyCount' = destroyCount + 1
    /\ callerPc' = "done"
    /\ usedAfterFree' = (usedAfterFree \/ (destroyCount > 0))
    /\ UNCHANGED <<state, done, workerPc, threadDetached>>

\* A finished run keeps stuttering, so a run that has nothing left to do is
\* not reported as a deadlock.
Done ==
    /\ workerPc = "done"
    /\ callerPc = "done"
    /\ UNCHANGED vars

Next ==
    \/ WorkerPerform
    \/ WorkerSwapCompleted
    \/ CallerWaitOk
    \/ CallerTimeoutSwap
    \/ CallerJoinAndDestroy
    \/ Done

Spec == Init /\ [][Next]_vars /\ WF_vars(Next)

\* Nobody frees the same job twice.
NoDoubleFree == destroyCount <= 1

\* No thread reads or writes a job field, or posts or waits on job.done, after
\* the job is freed.
NoUseAfterFree == ~usedAfterFree

\* A run that finished, with both threads done, freed the job exactly once: it
\* neither leaks the job nor loses the free to a thread that never ran.
NoLeakOnTermination ==
    (callerPc = "done" /\ workerPc = "done") => destroyCount = 1

============================================================================
