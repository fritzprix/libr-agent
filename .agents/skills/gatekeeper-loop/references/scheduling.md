# Scheduling

| Command                 | Behavior                                                                 |
| ----------------------- | ------------------------------------------------------------------------ |
| `/gatekeeper-loop`      | Run one tick now.                                                        |
| `/gatekeeper-loop 10m`  | Arm a recurring tick (10 minutes), then run one tick now.                |
| `/gatekeeper-loop tick` | Run one tick. The recurring tick sends this.                             |
| `/gatekeeper-loop stop` | Stop the recurring tick. Running ticks finish.                           |

Each tick reads the base again: the current branch of the main checkout (`python3 .agents/skills/loop-shared/scripts/loop_base.py show`).

## Shell harness (Cursor and similar)

1. Check `pgrep -af AGENT_LOOP_TICK_gatekeeper_loop` first. Do not start a second loop.
2. Start one background loop with notification pattern `^AGENT_LOOP_TICK_gatekeeper_loop`:
   - Bash: `while true; do sleep 600; echo 'AGENT_LOOP_TICK_gatekeeper_loop {"prompt":"/gatekeeper-loop tick"}'; done`
   - PowerShell: `while ($true) { Start-Sleep -Seconds 600; Write-Output 'AGENT_LOOP_TICK_gatekeeper_loop {"prompt":"/gatekeeper-loop tick"}' }`
3. On each notification, run one tick.
4. Stop: terminate the loop process.
