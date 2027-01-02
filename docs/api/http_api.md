# LibrAgent HTTP API Documentation

LibrAgent provides a robust HTTP API for remote management of AI agents, sessions, and multi-tool orchestration. This guide is intended for client developers building third-party integrations, automated test runners, or headless benchmark environments (e.g., `tau-bench`, `agent-bench`).

## Server Configuration

- **Default Base URL**: `http://localhost:3030` (configurable in app settings)
- **Content-Type**: `application/json`
- **Access control**:
  - Requests with a non-empty `Origin` header are rejected (`403`). CLI clients (Harbor, libr-delegate, bench scripts) omit `Origin` and are unaffected.
  - When the server is bound to loopback only (default), `Host` must be `localhost`, `127.0.0.1`, or `[::1]` (optional port). This mitigates DNS rebinding.
  - When **Expose to network** is enabled, the Host loopback check is skipped so LAN clients can use the machine IP; Origin rejection still applies.
- **Authentication** (required by default, #3786):
  - Every request to `/api/*` and `/mcp` needs `Authorization: Bearer <token>` (`libr_...`); unauthenticated requests get `401` with a `WWW-Authenticate` header. The wake route (`/api/sessions/:id/wake/:token`, path token) and the loopback pairing endpoint (`POST /api/pairings`) authenticate themselves and stay open.
  - Key sources, in precedence order: an injected `LIBRAGENT_SESSION_API_KEY` / `LIBRAGENT_SESSION_API_KEY_FILE` (read and removed at startup), otherwise the owner's per-user key file `session_api_key` in the profile data directory — created owner-only (`0600` / protected DACL) on first start and reused afterwards — plus keys issued via the pairing flow (`POST /api/pairings` + UI approval).
  - Local clients (the TUI) read the same key file and send the Bearer header automatically. An unusable key file fails closed: every request is rejected.
- **CORS**: Cross-origin browser access is not enabled (no `Access-Control-Allow-Origin`).
- **Finding the running backend**: after it binds, the process that hosts this API writes its own record `<database file>.backend.<pid>.json` next to its SQLite database, for example `libragent_v2.db.backend.12345.json`:

  ```json
  { "pid": 12345, "port": 3030, "startedAtMs": 1739000000000 }
  ```

  Every running backend publishes a record of its own, so a second runtime never hides the first. Another process on the same profile scans these records and picks the newest one that is live: `pid` is a running process and the port accepts a connection. Records whose pid is definitively dead are deleted on scan. The records are not a lock: a second app is never refused because of them. Multiple backends may run on one profile — the second binds the next free port instead of being turned away (#2855). Only the first live backend on a profile runs startup session recovery; a later process skips recovery (`recovery: "skipped"`) so it never resets the first backend's busy or queued sessions (temporary until #2856 ownership). Script probes that walk `http_port.*` may land on any healthy port (glob/pid order), not necessarily the newest live record — set `LIBRAGENT_HTTP_PORT` / `BASE` explicitly when targeting a specific backend.

- **Finding the port from a script**: each backend also writes its bound port to `~/.libragent/http_port.<pid>` (one file per process, so several backends never overwrite each other). A crashed process can leave its file behind, so probe each candidate until one answers:

  ```bash
  KEY="${LIBRAGENT_SESSION_API_KEY:-$(cat "${XDG_DATA_HOME:-$HOME/.local/share}/com.fritzprix.libragent/session_api_key" 2>/dev/null)}"
  PORT=""
  for f in "$HOME"/.libragent/http_port.*; do
    p=$(cat "$f" 2>/dev/null) || continue
    curl -sf -m 1 -H "Authorization: Bearer ${KEY}" "http://127.0.0.1:$p/api/health" >/dev/null 2>&1 && PORT=$p && break
  done
  : "${PORT:=3030}"
  ```

- **Per-process resources (#2858)**: when several backends run on one profile, each process also isolates:

  | Resource                | Artifact                                                                                                                                                                                        |
  | ----------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
  | File log                | `libragent.<pid>.log` under the app log dir; a dead process's log is archived to `libragent_<timestamp>_<pid>.log` at the next start so retention applies                                       |
  | Extension bridge        | binds `3847` then the next free port; writes `~/.libragent/extension_bridge_port.<pid>`                                                                                                         |
  | Sticky Chromium profile | the first backend keeps `browser_agent_profile`; only a second live backend takes `browser_agent_profile.<pid>`, and it is removed once that pid is dead                                        |
  | WebView cache           | Windows: the first backend keeps the default profile, a second live backend takes `<data_dir>/webview/<pid>` via `WEBVIEW2_USER_DATA_FOLDER`. Linux and macOS: shared — a documented limitation |
  | MCP host                | each backend owns its own stdio server children; the shared pending keychain-delete file is replaced with a per-write temp name (concurrent updates are last-writer-wins)                       |

  Point the Chrome extension Options port at the backend you intend to control (Settings → System → Chrome extension bridge shows the bound port). Set `LIBRAGENT_EXTENSION_BRIDGE_PORT` to pin a preferred start port.

  The first backend on a profile always keeps the shared resource, so a single GUI keeps its WebView storage (localStorage, IndexedDB, cookies) and agent logins across restarts. Isolation switches on only when a second live backend is detected.

- **OAuth / deep links with multiple GUIs**: each GUI registers the `libr-agent://` deep-link handler and MCP OAuth may bind a fixed loopback callback port. With more than one GUI on the same profile, the OS may deliver a custom-scheme callback to any instance, and two concurrent loopback OAuth flows can collide on the callback port. Prefer a single GUI for custom-scheme or loopback OAuth, or run concurrent flows only after ensuring distinct callback ports.

### Headless `libragent-cli` (not this HTTP server)

One-shot `libragent-cli -p` / `libragent -p` runs use an **ephemeral** SQLite copy of the profile (session tables cleared, then `VACUUM`), not this per-process HTTP API. Output is stdout (`text`, `json`, or `stream-json`). That path is **exempt** from [Session Ownership](#session-ownership) and starts no scheduler. **Merge-or-fork write-back** into the profile DB with secret redaction and no JSONL history — insert a new session, or merge into `--session <id>` when its version is unchanged and no live GUI owns it, else insert a fork with `forked_from` — is planned (#2859 / #2860) and is **not** implemented yet.

---

## ⚠️ Error Handling

LibrAgent uses standard HTTP status codes to indicate the success or failure of an API request. All error responses follow a unified JSON schema.

### Error Response Schema

```json
{
  "error": "Detailed explanation of which operation failed and why."
}
```

### Common Status Codes

| Code  | Description                                                                                                                        |
| :---- | :--------------------------------------------------------------------------------------------------------------------------------- |
| `200` | **Success**: The request was handled successfully.                                                                                 |
| `201` | **Created**: The resource (e.g., Session) was successfully created.                                                                |
| `400` | **Bad Request**: The request body is malformed or contains invalid values (e.g., non-absolute paths).                              |
| `404` | **Not Found**: The requested resource (Assistant, Session) does not exist.                                                         |
| `409` | **Conflict**: A GUI open was refused because the session is open in another process (see [Session Ownership](#session-ownership)). |
| `500` | **Internal Error**: An unexpected server-side error occurred (e.g., DB failure, config corruption).                                |

---

## 🚀 Session Management

### Session ID forms (external)

HTTP session APIs use one session id string for responses. Requests accept the
exact storage id, and as a **read-only** legacy fallback also accept a bare
last-10 suffix or optional `session-{suffix}` when it uniquely matches.

| Direction               | Form                                                                 |
| ----------------------- | -------------------------------------------------------------------- |
| **Responses**           | Exact storage id (new sessions: 10 lowercase hex, e.g. `a1b2c3d4e5`) |
| **Requests** (`:id`, …) | Exact id first; unique legacy short / `session-{…}` fallback         |

---

### Create Session

Creates a new isolated agent session and starts an initial workflow.

- **Method**: `POST`
- **Path**: `/api/sessions`
- **Success Code**: `201 Created`

#### Request Body

```json
{
  "assistantId": "string (required)",
  "name": "string (optional)",
  "model": "string (optional, e.g., 'gpt-4o' or 'claude-3-5-sonnet')",
  "provider": "string (optional, e.g., 'openai' or 'anthropic')",
  "workspacePath": "absolute path (optional)",
  "workspaceIsolation": "host | docker (optional)",
  "dockerConfig": {
    "image": "string (optional; default: ghcr.io/fritzprix/libragent-session:<app version>)",
    "env": { "KEY": "VALUE" }
  },
  "executionMode": "normal | yolo | unsafe (optional)",
  "request": "initial user prompt (optional; omit or blank to create an idle session without starting a workflow)",
  "parentSessionId": "string (optional; exact id or unique legacy short ref)",
  "maxDepth": 5,
  "maxFanout": 3,
  "orgId": "string (optional)",
  "orgName": "string (optional)",
  "orgRootSessionId": "string (optional; exact id or unique legacy short ref)"
}
```

> [!NOTE]
> If `model` and `provider` are omitted, the API automatically falls back to the user's **Preferred Model** in global settings.

> [!NOTE]
> `executionMode` is applied **before** the initial workflow starts (or immediately when creating an idle session with no `request`). Use `yolo` for unattended benchmark/automation runs that need standard tools auto-approved, or `unsafe` when hard-approval tools must also run without a human. When omitted, child sessions inherit a non-`normal` parent mode; otherwise the session defaults to `normal`.

#### Execution Mode & Tool Approval Matrix

| Execution Mode     | Standard Approval Tools                                                                                                                                                                                                                                                                                                                                                                                                                               | Hard Approval Tools                                                                                                                                                                                                                                |
| :----------------- | :---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | :------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `normal` (default) | **Requires approval** (`workspace__writeFile`, `workspace__strReplace`, `workspace__editFile`, `workspace__editObject`, `workspace__runShell`, `workspace__runInPersistentShell`, `workspace__spawnProcess`, `workspace__runPowerShell`, `workspace__runInPersistentPowerShell`, `workspace__runCmd`, `workspace__runInPersistentCmd`, `workspace__stopProcess`, `scheduled_task__*` write tools, `media__captureScreen`, `desktop__computerControl`) | **Requires hard approval** (`tool__registerServer` except unauthenticated curated catalog presets, `tool__updateServer`, `media__deployAssistPlugin`, and dynamic shell evaluation: `$(...)`, backticks, `<(...)`, `>(...)`, `eval`, and `source`) |
| `yolo`             | **Auto-approved**                                                                                                                                                                                                                                                                                                                                                                                                                                     | **Requires hard approval** (waits for explicit approval or a raise to `unsafe`)                                                                                                                                                                    |
| `unsafe`           | **Auto-approved**                                                                                                                                                                                                                                                                                                                                                                                                                                     | **Auto-approved**                                                                                                                                                                                                                                  |

> [!NOTE]
> Destructive commands and sensitive or protected paths (such as `~/.ssh`, `~/.aws`, application database, and restricted system directories) are **blocked** in every execution mode, not routed to hard approval.

> [!NOTE]
> When `request` is omitted or blank, the session is created in `idle` status and no workflow is started. This is useful for API smoke checks that only need to verify configuration (for example `executionMode`) without burning an LLM turn.

#### Response Body

```json
{
  "id": "a1b2c3d4e5",
  "name": "Session Name",
  "status": "Idle | Provisioning",
  "parentSessionId": null,
  "lineageId": "a1b2c3d4e5",
  "depth": 0,
  "maxDepth": 5,
  "maxFanout": 3,
  "orgId": null,
  "orgName": null,
  "orgRootSessionId": null
}
```

`id`, `parentSessionId`, `lineageId`, and `orgRootSessionId` are exact session ids (new sessions: 10 hex).

---

### Get Session Status

Retrieves current session metadata and execution state.

- **Method**: `GET`
- **Path**: `/api/sessions/:id`
- **`:id`**: exact session id, or unique legacy short / `session-{…}` ref

#### Response Body

```json
{
  "id": "a1b2c3d4e5",
  "name": "string",
  "status": "Idle | Busy | Paused | Error | Provisioning",
  "model": "string",
  "provider": "string",
  "assistantId": "string",
  "parentSessionId": "string (nullable)",
  "lineageId": "string",
  "depth": 0,
  "maxDepth": 5,
  "maxFanout": 3,
  "orgId": "string (nullable)",
  "orgName": "string (nullable)",
  "orgRootSessionId": "string (nullable)",
  "isBookmarked": false,
  "createdAt": 1739000000000,
  "updatedAt": 1739000000000,
  "lastViewedAt": 1739000000000,
  "lastMessageAt": 1739000000000,
  "lastAttentionAt": null,
  "lastAttentionReason": "recurringStop | pendingApproval | null",
  "executionMode": "normal | yolo | unsafe",
  "workspaceOverride": "string (nullable)",
  "workspaceIsolation": "host | docker",
  "dockerConfig": null,
  "dockerContainerName": null,
  "dockerHostWorkspacePath": null,
  "statusReason": "string (nullable)",
  "pendingApprovals": [
    {
      "toolCallId": "call-uuid",
      "toolName": "workspace__runShell",
      "reason": "Command substitution requires approval",
      "commandPreview": "echo $(whoami)",
      "approvalKind": "standard | hard",
      "requestId": "approval-request-uuid (optional)"
    }
  ]
}
```

- `lastAttentionReason`: `null`, `"recurringStop"` (a recurring scheduled task stopped or completed), or `"pendingApproval"` (the session is `busy` and waiting on one or more tool approvals listed in `pendingApprovals`).
- `pendingApprovals`: Active tool calls currently awaiting approval while `status` remains `busy`. Each entry includes `toolCallId`, `toolName`, `reason`, `commandPreview`, `approvalKind` (`"standard"` or `"hard"`), and optional channel relay `requestId`.
- `statusReason`: Tells why the session has its current status. When a Docker session cannot prepare its container (for example, a failed image pull or a missing attach container), `status` is `Error` and `statusReason` contains the failure. Session env values, wake tokens, and session API keys are replaced with `[redacted]`. The value stays after an app restart. The next status change clears it.

---

### Update Session Execution Mode

Updates the session's `executionMode` (`normal`, `yolo`, or `unsafe`) using the same authentication guard as session creation. Raising the mode automatically approves and releases any pending approvals covered by the new mode (`yolo` releases `standard` approvals; `unsafe` releases both `standard` and `hard` approvals). Lowering the mode is always allowed.

- **Method**: `PATCH`
- **Path**: `/api/sessions/:id`

#### Request Body

```json
{
  "executionMode": "normal | yolo | unsafe"
}
```

#### Response Body

```json
{
  "id": "a1b2c3d4e5",
  "executionMode": "unsafe",
  "resolvedApprovalIds": ["call-uuid"]
}
```

---

### Terminate Session

Immediately stops any running workflows and cleans up session resources.

- **Method**: `POST`
- **Path**: `/api/sessions/:id/terminate`

#### Response Body

```json
{
  "success": true
}
```

---

### Delete Session

Deletes a session and cascaded descendants from the database and in-memory state.

- **Method**: `DELETE`
- **Path**: `/api/sessions/:id`

#### Response Body

```json
{
  "success": true,
  "deletedIds": ["a1b2c3d4e5", "f6e5d4c3b2"]
}
```

`deletedIds` are exact session ids.

---

### Get Child Sessions

Retrieves a list of child sessions spawned by a parent session.

- **Method**: `GET`
- **Path**: `/api/sessions/:id/children`

#### Response Body

```json
{
  "parentSessionId": "a1b2c3d4e5",
  "count": 2,
  "children": ["1111111111", "2222222222"]
}
```

---

### List Sessions

Lists sessions, most recent activity first.

- **Method**: `GET`
- **Path**: `/api/sessions`
- **Query Parameters** (all optional):
  - `limit`: `number` (default: 50, max: 200)
  - `cursorUpdatedAt`, `cursorId`: the `nextCursor` of the previous page; give both or neither
  - `search`: case-insensitive match on session name/id or assistant name
  - `status`: `idle | busy | paused | error | queued | provisioning`
  - `bookmarked`: `true` for bookmarked sessions only

#### Response Body

```json
{
  "sessions": [
    {
      "id": "a1b2c3d4e5",
      "name": "string",
      "status": "idle",
      "workspaceOverride": "string (nullable)",
      "updatedAt": 1739000000000,
      "lastMessageAt": 1739000000000,
      "openElsewhere": false
    }
  ],
  "nextCursor": { "updatedAt": 1739000000000, "id": "a1b2c3d4e5" }
}
```

Each entry has the session fields of [Get Session Status](#get-session-status), without `pendingApprovals`, plus `openElsewhere`: `true` when the session is held by a live process — for an external HTTP caller that includes the host's own sessions (see [Session Ownership](#session-ownership)). `nextCursor` is `null` on the last page.

---

### Session Events (stream)

Follows one session as [server-sent events](https://developer.mozilla.org/en-US/docs/Web/API/Server-sent_events), so a frontend does not have to poll.

- **Method**: `GET`
- **Path**: `/api/sessions/:id/events`
- **Response**: `text/event-stream`

| Event     | Data                                                                                                     | Sent when                                                                                         |
| :-------- | :------------------------------------------------------------------------------------------------------- | :------------------------------------------------------------------------------------------------ |
| `status`  | The [Get Session Status](#get-session-status) body, including `pendingApprovals` and `pendingUserPrompt` | First, then whenever any field changes                                                            |
| `message` | One [Message Object](#message-object)                                                                    | A message is stored, or a stored message changes. Replace any message you hold with the same `id` |
| `end`     | `{}`                                                                                                     | The session no longer exists. The stream then closes                                              |

Messages that existed when the stream opened are not replayed; read them with [Get Messages](#get-messages). The stream carries what the backend stores. Token-by-token model output is produced by the frontend that runs the LLM call and is not part of this stream.

---

### Resume Session

Loads a paused/crashed session into active memory and resumes the workflow.

- **Method**: `POST`
- **Path**: `/api/sessions/:id/resume`

#### Response Body

```json
{
  "status": "resumed"
}
```

---

### Session Ownership

Each `libragent` GUI process hosts its own Session API backend (#2855). A profile may run several backends at once (each with its own `http_port.<pid>` and `.backend.<pid>.json` record). They share the profile SQLite file for persisted data, but session **execution** and ownership are scoped to **one backend process**.

Ownership lives in the profile database and belongs to the backend **process**, not to a window: a GUI refuses to open a session a live sibling backend holds (`409` on its own open path) and lists it as `openElsewhere` until the owner's process is proven dead or its ownership row goes stale (#2856). A process that runs no HTTP server (headless `libragent-cli` / `libragent -p`) never participates in ownership.

- **Header**: do not send `x-frontend-attachment`. Any value returns `400`; the attachment registry, its heartbeats, and `POST /api/frontends` were removed (#2854).
- **Claiming routes** (`POST /api/sessions/:id/open`, `POST /api/sessions/:id/resume`, `POST /api/sessions/:id/messages`, and `POST /api/sessions`): an HTTP caller neither claims a session nor is refused for ownership. Process ownership applies to the GUI that opened the session.
- **Read-only routes** never claim and are never refused for ownership: `GET /api/sessions/:id`, `GET /api/sessions/:id/messages`, and the event stream. `GET /api/sessions` sets `openElsewhere: true` on sessions held by any live process — for an external (headerless) caller that includes the host's own sessions.
- **Liveness**: the owner's heartbeat runs every 5 s; an ownership row is stale after 15 s without one, and a foreign row is released only when its process is proven dead — a probe that cannot prove death keeps it live.

| Status | Body `error`                                                          | Cause                                                                                                                                                            |
| :----- | :-------------------------------------------------------------------- | :--------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `409`  | `Session <id> is open in another process`                             | The GUI/IPC open path only: a live sibling process owns the session. HTTP claiming routes never return it; ownership shows as `openElsewhere` on the list reply. |
| `400`  | `x-frontend-attachment is not supported; attachment registry removed` | Any `x-frontend-attachment` header is rejected (#2854).                                                                                                          |

**Exempt (no ownership checks on claiming routes):**

- **Headless `libragent-cli` / `libragent -p`**: ephemeral runtime only; it never participates in the ownership guard and runs no scheduler (see `docs/specs/libragent-cli-interface.md` §3.1).
- **External scripts** without `x-frontend-attachment`: they neither claim a session nor receive `409` for ownership (pre-#2759 automation behavior).

---

## 💬 Messaging

### Send Message

Sends a new user message to an existing session.

- **Method**: `POST`
- **Path**: `/api/sessions/:id/messages`
- **Behavior**:
  - If session is **Idle**: Starts a new workflow immediately.
  - If session is **Busy**: Queues the message for sequential processing.
  - If session is **Busy**, the optional `tier` field selects the waiting
    tier: `"idle"` (Tier 1, the default — claimed when the running workflow
    finishes) or `"immediate"` (Tier 2 — claimed at the start of the next LLM
    turn, ahead of Tier 1 prompts). Any other value is rejected with `400`.

#### Request Body

```json
{
  "content": "New message text",
  "source": "api", // Optional message source (defaults to "api")
  "tier": "idle" // Optional: "idle" (default) | "immediate" — busy-session waiting tier
}
```

#### Response Body

```json
{
  "id": "message-uuid",
  "status": "processed | queued"
}
```

---

### Get Messages

Retrieves the message history for a session.

- **Method**: `GET`
- **Path**: `/api/sessions/:id/messages`
- **Query Parameters**:
  - `limit`: `number` (default: 50)

#### Response Body

```json
{
  "messages": [
    {
      "id": "string",
      "role": "user | assistant | tool",
      "content": [
        {
          "type": "text",
          "text": "Hello world"
        }
      ],
      "createdAt": 1739000000000
    }
  ]
}
```

---

## 🔌 Channels & Tool Approvals

These endpoints are crucial for **headless automated testing**. They allow external scripts to simulate remote notifications and programmatic tool permissions.

### Inject Channel Message (Scoped)

Injects a channel-originated system notification into a specific session.

- **Method**: `POST`
- **Path**: `/api/sessions/:id/channel`

#### Request Body

```json
{
  "serverName": "github-webhook",
  "content": "A new PR was opened by user-123",
  "meta": {
    "action": "opened",
    "prNumber": "42"
  }
}
```

#### Response Body

```json
{
  "messageId": "msg-uuid",
  "status": "processed | queued"
}
```

---

### Inject Channel Message (Auto-Route)

Automatically routes a channel message to the uniquely active session listening on that channel.

- **Method**: `POST`
- **Path**: `/api/channel`

#### Request Body

```json
{
  "serverName": "github-webhook",
  "content": "PR #42 updated"
}
```

#### Response Body

```json
{
  "messageId": "msg-uuid",
  "sessionId": "active-session-uuid",
  "sessionName": "Benchmark Task 1",
  "status": "processed"
}
```

---

### Programmatic Tool Approval

Responds to a pending tool execution approval (e.g., executing shell commands in a benchmark) from an external script.

- **Method**: `POST`
- **Path**: `/api/sessions/:id/channel/permission`

#### Request Body

Provide either `toolCallId` (from `GET /api/sessions/:id` `pendingApprovals`) or `requestId` (from a channel permission relay event):

```json
{
  "toolCallId": "call-uuid",
  "requestId": "approval-request-uuid (optional if toolCallId is provided)",
  "behavior": "allow | deny"
}
```

#### Response Body

```json
{
  "requestId": "approval-request-uuid (nullable)",
  "toolCallId": "call-uuid",
  "approved": true
}
```

---

### Answer a User Prompt

Answers or cancels the question a session is waiting on (`ui__askUser`, or a secret request). The waiting prompt is `pendingUserPrompt` in [Get Session Status](#get-session-status); it carries the `requestId` to send back and never carries a secret value.

- **Method**: `POST`
- **Path**: `/api/sessions/:id/channel/prompt`

#### Request Body

```json
{
  "requestId": "prompt-request-uuid",
  "action": "answer | cancel",
  "value": "the answer (required when action is answer)"
}
```

A `requestId` that does not match the waiting prompt returns `404`.

---

## 🤖 Assistants

### List Assistants

Lists all configured assistant roles available on the platform.

- **Method**: `GET`
- **Path**: `/api/assistants`

#### Response Body

```json
{
  "assistants": [
    {
      "id": "string",
      "name": "Coder",
      "description": "Software development specialist",
      "config": "JSON String"
    }
  ]
}
```

---

### Get Assistant

Retrieves details for a specific assistant.

- **Method**: `GET`
- **Path**: `/api/assistants/:id`

#### Response Body

```json
{
  "id": "string",
  "name": "Coder",
  "config": "{...}",
  "created_at": 1739000000000,
  "updated_at": 1739000000000
}
```

---

## 🏥 System

### Health Check

Checks if the server is running, and whether it is ready to run a session.

- **Method**: `GET`
- **Path**: `/api/health`

#### Response Body

```json
{
  "status": "ok",
  "service": "libr-agent-session-api",
  "version": "0.9.31",
  "ready": true,
  "recovery": "pending | ok | failed | skipped"
}
```

- `status: "ok"` only means the HTTP server answered. Wait for `ready: true` before sending work.
- `ready` becomes `true` when startup session recovery has ended.
- `recovery` says how it ended: `ok`; `failed` (sessions from a previous run may still be marked busy); or `skipped` (another live backend owns the sessions, so this process left them alone). `pending` goes with `ready: false`.

---

### Preferred Model

Returns the global preferred model used when session create omits `model`/`provider`.

- **Method**: `GET`
- **Path**: `/api/settings/preferredModel`

#### Response Body

```json
{
  "model": "gpt-4o",
  "provider": "openai",
  "harborModel": "openai/gpt-4o"
}
```

---

### Complexity Model Mapping

Per-level model overrides for sub-agent tools (`agent__spawnSession` / `agent__messageToSession` `complexity` parameter). A `null` level inherits the normal parent → preferred-model chain.

- **Method**: `GET` | `PUT`
- **Path**: `/api/settings/complexityModelMapping`

#### GET Response / PUT Body

```json
{
  "low": { "model": "gpt-4o-mini", "provider": "openai" },
  "normal": null,
  "high": { "model": "claude-opus", "provider": "anthropic" }
}
```

`PUT` validates each level as `null` or `{ model, provider }` (both non-empty strings) and returns the normalized object.

---

## 📦 Data Structures

### Message Object

| Field       | Type                | Description                     |
| :---------- | :------------------ | :------------------------------ |
| `id`        | `string`            | Unique identifier.              |
| `role`      | `string`            | `user`, `assistant`, or `tool`. |
| `content`   | `Array<MCPContent>` | Array of content items.         |
| `createdAt` | `number`            | Unix timestamp (ms).            |

### MCPContent Object

Used inside the message `content` array to support rich output.

```json
{
  "type": "text",
  "text": "The content string",
  "isError": false
}
// OR
{
  "type": "thinking",
  "thinking": "The internal chain of thought",
  "thinkingTime": 1.2
}
```
