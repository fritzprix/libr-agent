# Scheduling

| Command                 | Behavior                                                                 |
| ----------------------- | ------------------------------------------------------------------------ |
| `/gatekeeper-loop`      | Record the base, then run one tick now.                                  |
| `/gatekeeper-loop 10m`  | Record the base, arm a recurring tick (10 minutes), then run one tick.  |
| `/gatekeeper-loop tick` | Run one tick with the recorded base. The recurring tick sends this.     |
| `/gatekeeper-loop stop` | Stop the recurring tick. Running ticks finish.                           |

Record the base at loop start, in the checkout where you start the loop: `python3 .agents/skills/loop-shared/scripts/loop_base.py record --loop gatekeeper-loop`. Its current branch is the base for every tick. `tick` never records it again.

## Shell harness (Cursor and similar)

1. Check `pgrep -af AGENT_LOOP_TICK_gatekeeper_loop` first. Do not start a second loop.
2. Start one background loop with notification pattern `^AGENT_LOOP_TICK_gatekeeper_loop`:
   - Bash: `while true; do sleep 600; echo 'AGENT_LOOP_TICK_gatekeeper_loop {"prompt":"/gatekeeper-loop tick"}'; done`
   - PowerShell: `while ($true) { Start-Sleep -Seconds 600; Write-Output 'AGENT_LOOP_TICK_gatekeeper_loop {"prompt":"/gatekeeper-loop tick"}' }`
3. On each notification, run one tick.
4. Stop: terminate the loop process.
