---
title: Built-in Tools Guide
description: 'Reference for LibrAgent built-in MCP tools across workspace, browser, knowledge, and agent servers.'
---

# Built-in Tools Guide

LibrAgent comes with an out-of-the-box set of native **Built-in Tools**, enabling agents to inspect files, edit code, browse the web, capture screenshots, and execute terminal commands immediately without requiring external tool setups.

When you send a request, the agent autonomously selects and invokes the most appropriate tools to complete your task.

---

## 🛡️ Safety & Execution Approval Policies

Tool execution remains strictly under user supervision:

| Tool Category                 | Safety Policy                                                                    | Key Operations                                                                              |
| ----------------------------- | -------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------- |
| **Read-Only Tools**           | Automatic execution                                                              | Reading files, viewing web pages, searching session history                                 |
| **System Modification Tools** | **Approval Dialog** (Normal mode)                                                | Running shell commands (`runShell`, `runPowerShell`), creating or modifying files           |
| **Desktop Control Tools**     | **Approval Dialog** (Normal mode; runs without approval in YOLO and Unsafe mode) | Taking desktop screenshots (`captureScreen`), simulating mouse/keyboard (`computerControl`) |

> [!TIP]
> For unattended background runs (e.g., Scheduled Tasks), you can switch the execution mode to **YOLO** or **Unsafe** to auto-approve standard tool executions without blocking on confirmation popups.

---

## 🛠️ Core Tool Capabilities

### 1. Workspace & Files (`workspace`)

Agents inspect and edit files directly within your configured project directory.

- **Reading & Searching**: Understands codebase structure and text documents.
- **Precise Line Edits**: Makes surgical replacements without overwriting entire files.
- **Terminal Execution**: Runs builds, test suites, or package managers and captures output.

### 2. Web Browsing (`browser`)

Interacts with the web through an isolated browser process.

- **Web Navigation**: Reads online documentation, technical articles, and live feeds.
- **Visual Verification**: Captures screenshots of rendered web pages.

### 3. Media & Desktop Interaction (`media`, `desktop`)

Handles visual analysis and operating system interactions.

- **Screen Capture**: Inspects error windows or UI layouts visually.
- **Mouse & Keyboard Control**: Simulates clicks, typing, and shortcuts for GUI workflows. _(Requires approval in Normal mode; runs without approval in YOLO and Unsafe mode)_
- **Docker virtual display**: When a Docker session enables a virtual display, screen capture and mouse/keyboard control run only inside that container's virtual display, never on your host computer. Docker sessions without a virtual display reject both actions.

### 4. Planning & Scheduling

Organizes complex multi-step work so it finishes reliably.

- **Step-by-step plans**: Breaks a large request into smaller checklist items and shows progress in the chat. When one request finishes, the next one starts clean.
- **Scheduled tasks**: Registers work to run automatically at set times (daily, weekly, and so on).

---

## ⚙️ Optimizing Tools per Assistant

Enabling every tool in all sessions increases the context tokens the LLM must consume to read tool definitions.

1. Navigate to **Assistants** in the sidebar.
2. Select **Edit → Tools** on any assistant profile.
3. Keep only relevant tools active (e.g., enable `workspace` for coding assistants, `browser` for research assistants).

---

## 📖 Technical Reference: Tool Identifiers (`{server}__{tool}`)

For power users and prompt engineering, below is the primary built-in tools inventory:

| Server               | Tool Identifier                                                     | Description                                                                       | Default Status                                                           |
| -------------------- | ------------------------------------------------------------------- | --------------------------------------------------------------------------------- | ------------------------------------------------------------------------ |
| **`workspace`**      | `workspace__readFile`                                               | Slice and read file contents                                                      | Core (Default)                                                           |
|                      | `workspace__writeFile`                                              | Create or overwrite files                                                         | Core (Default)                                                           |
|                      | `workspace__strReplace`                                             | Exact string replacement in file                                                  | Core (Default)                                                           |
|                      | `workspace__editObject`                                             | Structured edits in JSON and TOML files                                           | Core (Default)                                                           |
|                      | `workspace__listDirectory`                                          | List files and directories                                                        | Core (Default)                                                           |
|                      | `workspace__runShell`                                               | Execute shell command (async supported; Unix host and Docker)                     | Core (Default)                                                           |
|                      | `workspace__runPowerShell` / `workspace__runInPersistentPowerShell` | Execute PowerShell command, including persistent session (Windows host only)      | Core (Default)                                                           |
| **`browser`**        | `browser__navigateToUrl`                                            | Navigate to URL and wait for load                                                 | Optional                                                                 |
|                      | `browser__takeScreenshot`                                           | Capture viewport or full page screenshot                                          | Optional                                                                 |
|                      | `browser__getPageContent`                                           | Extract webpage text & DOM structure                                              | Optional                                                                 |
|                      | `browser__clickElement`                                             | Click DOM element                                                                 | Optional                                                                 |
| **`desktop`**        | `desktop__computerControl`                                          | Mouse clicks, movement, and keyboard typing                                       | Optional (Approval in Normal mode; runs without approval in YOLO/Unsafe) |
| **`media`**          | `media__captureScreen`                                              | Capture desktop display or area                                                   | Optional (Approval in Normal mode; runs without approval in YOLO/Unsafe) |
|                      | `media__seeContent`                                                 | Analyze **visual** content in image files                                         | Optional                                                                 |
|                      | `media__listenContent`                                              | Analyze **audio** files (speech, sound)                                           | Optional                                                                 |
| **`planning`**       | `planning__createGoal`                                              | Create multi-step goals & todos                                                   | Optional                                                                 |
|                      | `planning__updateGoal`                                              | Update goal & step progress                                                       | Optional                                                                 |
| **`scheduled_task`** | `scheduled_task__createScheduledTask`                               | Register recurring background task                                                | Core (Default)                                                           |
|                      | `scheduled_task__listScheduledTasks`                                | List registered scheduled tasks                                                   | Core (Default)                                                           |
| **`agent`**          | `agent__listDevices`                                                | List paired devices with live online/offline status ([Devices guide](devices.md)) | Core (Default)                                                           |
|                      | `agent__spawnSession`                                               | Start a sub-agent session (`device` runs remotely; `fork` is not supported)       | Core (Default)                                                           |

Neither media tool accepts video files. For a video, extract the audio track for `media__listenContent`, or pick key frames as images for `media__seeContent`.

> [!NOTE]
> These identifiers are for power users and debugging. For everyday use, turn tools on or off in the assistant **Tools** tab.

### Passwords and keys for commands

Some commands need a password or an access key. The assistant does not ask for it in chat. A small private box opens instead, and you type the value there.

- The assistant never sees the value. It only knows the name of the value.
- The value stays only for the current chat session. Later commands in the same session can use it. Other sessions cannot.
- When the session ends, the app removes the value. Your computer settings do not change.

---

## 🧩 Need Additional Tools?

If you require integration with third-party services (GitHub, Slack, remote databases):

- Visit the [Extensions Guide](extensions.md) to add verified MCP presets with one click or register custom MCP servers.
