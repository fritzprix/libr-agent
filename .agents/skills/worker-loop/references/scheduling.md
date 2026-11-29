# Scheduling

| Command               | Behavior                                                                                                               |
| --------------------- | ---------------------------------------------------------------------------------------------------------------------- |
| `/worker-loop`        | Run one tick now.                                                                                                      |
| `/worker-loop 10m`    | Arm a recurring tick (10 minutes), then run one tick now.                                                              |
| `/worker-loop tick`   | Run one tick. The recurring tick sends this.                                                                           |
| `/worker-loop status` | Print `worker_state.py status`, `gh issue list --label needs-owner`, and `gh pr list --label needs-owner`. Do no work. |
| `/worker-loop stop`   | Run `worker_state.py scheduler clear`, then delete each schedule it prints. Running ticks finish.                      |

Each tick reads the base again: the current branch of the main checkout (`python3 .agents/skills/loop-shared/scripts/loop_base.py show`). New PRs target it.

## LibrAgent

1. `scheduled_task__listScheduledTasks()`. Do not add a second schedule.
2. `scheduled_task__scheduleCallback` with `cronExpression: "*/10 * * * *"`, `prompt: "/worker-loop tick"`, `isDaemon: false`.
3. `worker_state.py scheduler add --kind scheduled_task --id <taskId>`.
4. Stop: delete each printed task with `scheduled_task__deleteScheduledTask(taskId)`.

Set `$WORKER_LOOP_SESSION_ID` when you can, so a re-triggered tick reuses its slot.

## Shell harness (Cursor and similar)

1. Start one background loop with notification pattern `^AGENT_LOOP_TICK_worker_loop`:
   - Bash: `while true; do sleep 600; echo 'AGENT_LOOP_TICK_worker_loop {"prompt":"/worker-loop tick"}'; done`
   - PowerShell: `while ($true) { Start-Sleep -Seconds 600; Write-Output 'AGENT_LOOP_TICK_worker_loop {"prompt":"/worker-loop tick"}' }`
2. `worker_state.py scheduler add --kind process --id <pid>`.
3. On each notification, run one tick. `BUSY reason=same-session` means the last tick still runs.
4. Stop: terminate each printed PID.
