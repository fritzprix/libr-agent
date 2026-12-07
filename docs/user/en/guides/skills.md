---
title: Skills Guide
description: 'Who a skill applies to, how to call @skill, create and deploy with skill-creator / skill-deployer, and a short bundled catalog.'
---

# Skills Guide

> A skill is a **reusable procedure** the agent follows. Call it with `@skill:name` in chat, or let the agent pick one when it fits.  
> Some skills ship with the app. Others you create and attach to **this project**, **one assistant**, or **your whole account**.

---

## What is a Skill?

|                    | Description                                                                               |
| ------------------ | ----------------------------------------------------------------------------------------- |
| **What it is**     | Written steps for _when_ and _how_ to do a job (close to a playbook)                      |
| **What it is not** | Not a Settings screen and not an MCP server. It teaches how to use tools you already have |
| **Who uses it**    | You via `@skill:…`, or the agent when the task matches                                    |

Built-in and MCP tools **do the work**. Skills say **how to run the job**.  
To install MCP tools, see [Extensions](extensions.md) and [Custom MCP](custom-mcp.md).

---

## Who it applies to

When you place a skill (or ask deployer to place it), choose the **audience**.

| Audience                        | Meaning                              | Use when                                       |
| ------------------------------- | ------------------------------------ | ---------------------------------------------- |
| **This project (workspace)**    | Only this work folder / session side | Default. Try-outs and project-only procedures  |
| **This assistant**              | Only that assistant profile          | Different roles (coding vs research)           |
| **Your whole account (global)** | Available in almost every session    | Personal procedures you want everywhere        |
| **Built into the app**          | Skills LibrAgent ships               | You do not create these. See the catalog below |

If the same name exists in more than one place, the **narrower** audience wins (project → assistant → account → app built-in).

If the project already has IDE skills (for example Cursor), LibrAgent can discover those too.

### Where to check in the UI

| Goal                        | Where                                          |
| --------------------------- | ---------------------------------------------- |
| Browse and manage skills    | Sidebar **Extensions → Skills**                |
| Skills tied to an assistant | **Assistants** → Edit → **Skills** tab         |
| Create and install          | **Create and deploy** below (`skill-deployer`) |

### Easy mix-ups

| You might think                          | What to do                                                                                |
| ---------------------------------------- | ----------------------------------------------------------------------------------------- |
| “Put it in the system”                   | Use **your whole account (global)**. Do not put custom skills in the app’s built-in area. |
| “Edit the skills that came with the app” | The app may overwrite them. Make **your own** skill and deploy it.                        |
| “I’ll just copy folders myself”          | Easy to pick the wrong place. Prefer **`skill-deployer`**.                                |

---

## How to use (`@skill:`)

1. In Chat, type `@` and choose `@skill:`
2. Pick a name, then say what you want done.

```
@skill:deep-research
Compare recent announcements from vendors A and B into a Markdown report.
```

Attach files with `@file:path`. After a fresh deploy, the list often updates on the **next** message.

---

## Create and deploy

You do not need to memorize disk paths. Use these two skills in order.

| Step               | Call                    | What it does                                  |
| ------------------ | ----------------------- | --------------------------------------------- |
| 1. Draft and check | `@skill:skill-creator`  | Writes the procedure and validates the format |
| 2. Install         | `@skill:skill-deployer` | Installs it for the **audience** you choose   |

```
@skill:skill-creator
Create a weekly-notes skill and validate it strictly.
```

```
@skill:skill-deployer
Deploy weekly-notes to this project (workspace).
```

You can also install a skill directly from a GitHub repository or subfolder URL:

```
@skill:skill-deployer
Install the skill from https://github.com/owner/repo/tree/main/skills/my-skill for my whole account (global).
```

- Unsure where it should live? Choose **this project (workspace)**.
- Do **not** deploy into the app’s built-in area — the app may clear it.
- For an assistant-only skill, tell deployer **which assistant**.

---

## Skills that ship with the app (summary)

Chat `@skill:` autocomplete is the freshest list. Common names:

### Setup and environment

`setup-wizard`, `mcp-installer`, `agent-init`, `computer-diagnosis`

### Multi-agent and orchestration

How to split work across child sessions: [Sub-agents & orchestration](sub-agents.md).

`delegate`, `teamwork`, `org`, `divide-conquer`, `consensus-delegation`, `recruit`, `boost`

### Scheduling and wake-ups

`schedule`, `loop` ([Session loops](loop.md)), `call-me-back` ([Continue when done](call-me-back.md))

### Session and context

`context-recall` — Recover earlier decisions or details after the chat was compacted or summarized

### Research and documents

`deep-research`, `science-search`, `knowledge-distiller`, `docs`, `visualize`, `workspace-indexer`, `soul-awakening`

`science-search` — Search scholarly papers, look up DOIs, similar works, and citations (free, no API key)

`docs` — Turn Markdown into PDF, Word (DOCX), or PowerPoint (PPTX) with report, proposal, and minutes templates, and extract existing PDF, DOCX, or PPTX files back to Markdown

### Development and integrations

`git-workflow`, `email-integration`, `calendar-mgmt`, `telegram-cli`, `x-cli`, `ig-cli`, `skill-creator`, `skill-deployer`, `tool-creator`, `playbook-creator`

### Common combinations

| Goal                           | Try                                                     |
| ------------------------------ | ------------------------------------------------------- |
| Install runtimes               | `@skill:setup-wizard` + App Wizard                      |
| Recommended MCP                | [Extensions](extensions.md)                             |
| Custom MCP                     | [Custom MCP](custom-mcp.md) · `@skill:mcp-installer`    |
| Turn a procedure into a skill  | `skill-creator` → `skill-deployer`                      |
| Child sessions / teams         | [Sub-agents guide](sub-agents.md)                       |
| Recover pre-compaction context | `@skill:context-recall`                                 |
| Papers / DOIs                  | `@skill:science-search`                                 |
| Make a PDF, Word, or PPT file  | `@skill:docs`                                           |
| Email                          | `@skill:email-integration`                              |
| Assistants                     | [Assistants](assistants.md)                             |
| Recurring work                 | [Playbooks](playbooks.md) · [Automation](automation.md) |

---

## Plugins (Claude Code compatible)

Plugins are LibrAgent's main install unit. Install Claude Code plugins globally from the **Extensions** page (Plugins tab) or for a single session directly in chat:

- **Install in chat**: Type `/plugin install <source>` to add a plugin to the current session. The source can be a GitHub URL, any other git URL (for example a company GitLab), or a local folder path.
- **Update plugins**: Type `/plugin update` or use the update indicator in **Extensions**.
- **Manage in Extensions**: Each plugin row counts the skills, agents, MCP servers, commands, and hooks it brings, and standalone user skills get their own group.
- **What plugins can provide**:
  - **Skills** (automatically namespaced if a skill name collides)
  - **Slash commands** (`commands/`)
  - **Subagents** (`agents/`)
  - **MCP servers** (started after install-time approval)
  - **Lifecycle hooks** (`SessionStart`, `PreToolUse`, `PostToolUse`, `UserPromptSubmit`, `Stop`, `SubagentStop`, `PreCompact`, `SessionEnd`, `Notification`)

  - **Further hook events**: `UserPromptExpansion` (a plugin slash command expands), `MessageDisplay` (a reply is shown), `InstructionsLoaded` (a workspace instruction file is loaded), `ConfigChange` (app settings change), `CwdChanged` (a shell command changes directory), `PreModelSwitch`, `PostModelSwitch`

### Differences from Claude Code

- `MessageDisplay` runs once per completed reply. `displayContent` changes the live view only; the stored message is shown again after the session reloads.
- `ConfigChange` reports `user_settings` only, runs global plugins, and has an empty `session_id`.
- `InstructionsLoaded` reports `session_start` and `compact` loads of the workspace instruction file.
- The model switch events omit the prompt-cache and cost fields. A `PreModelSwitch` `ask` decision cancels the switch.
- `systemMessage` and `watchPaths` are ignored.

LibrAgent does not run these events. A plugin that declares one still installs, and the preview marks it as not supported:

| Event                              | Reason                                                  |
| ---------------------------------- | ------------------------------------------------------- |
| `PreSkillShellCommand`             | Skills do not run inline shell commands                 |
| `TeammateIdle`                     | No agent-team teammate lifecycle                        |
| `DirectoryAdded`                   | A session has one workspace and no add-directory action |
| `FileChanged`                      | No workspace file watcher                               |
| `WorktreeCreate`, `WorktreeRemove` | Git worktrees are not managed                           |
| `Elicitation`, `ElicitationResult` | The MCP client does not support elicitation             |
| `TaskCreated`, `TaskCompleted`     | Mapping them to planning todos needs product judgment   |

You can enable, disable, or uninstall plugins at any time from **Extensions** or the session tools modal. Uninstalling always asks for confirmation and lists every skill, agent, MCP server, and stored value it deletes.

---

## Related

- [Sub-agents & orchestration](sub-agents.md)
- [Extensions (MCP)](extensions.md)
- [Custom MCP](custom-mcp.md)
- [5-minute tutorial](../getting-started/5-minute-tutorial.md)
- [First agent chat](../getting-started/first-agent.md)
- [Troubleshooting](troubleshooting.md)
