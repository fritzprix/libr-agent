---
title: Shared-PC Security
description: 'Share one computer safely: separate OS accounts, screen lock, full-disk encryption, and what LibrAgent encrypts on its own — with honest boundaries.'
---

# Keeping a Shared PC Safe for the Whole Family

> This computer is shared. Conversations and files should stay private between people — but installing LibrAgent is only part of the story. **The OS protects some of it; LibrAgent protects the rest.** This guide walks through both, in order.

---

## 1. Give each person their own OS account

LibrAgent has no in-app profile switcher and no in-app lock screen. Instead, **one OS account = one LibrAgent**. Each OS account gets its own data folder and its own app instance, so separating accounts is what keeps conversations apart.

- **Windows**: Settings → Accounts → Other users → add a Microsoft or local account per person.
- **macOS**: System Settings → Users & Groups → add a user per person.
- **Linux**: create a user per person with your distribution's user tool (for example GNOME Settings → Users).

After that, each person signs in to **their own account** to use LibrAgent, and switches by signing out or switching accounts. Sharing one account means sharing the conversations, too.

---

## 2. Turn on screen lock with password re-authentication

An unlocked idle PC makes account separation pointless. Require a **password after sleep or idle**:

- **Windows**: Settings → Accounts → Sign-in options → "If you've been away, when should Windows require you to sign in again?" → Every Time or On wake from sleep.
- **macOS**: System Settings → Lock Screen → "Require password after screen saver begins or display is turned off".
- **Linux**: Settings → Personal → Screen (or Lock) → require password on sleep/idle.

---

## 3. Turn on full-disk encryption

Conversation data lives in files on the PC. **Full-disk encryption (FDE)** is what stops someone who steals or loses the whole machine from reading those files.

- **macOS**: FileVault — System Settings → Privacy & Security → "Turn On FileVault".
- **Windows**: BitLocker — Settings → Privacy & security → Device encryption / BitLocker drive encryption. On non-Pro Windows, device encryption covers the same ground.
- **Linux**: encrypt the disk with LUKS during installation. On an installed PC without FDE, encrypt the **home directory** instead (for example eCryptfs).

Without FDE, files sit on the disk unencrypted. LibrAgent's conversation encryption does not change that — the OS can still read its own files — so a shared PC should have FDE (or home-directory encryption) on.

---

## 4. What LibrAgent protects on its own

LibrAgent encrypts conversations with no extra setup:

- **The conversation database is encrypted.** The database file that stores sessions and messages is encrypted at the file level with SQLCipher. The encryption key is applied before the app reads anything, so copying the database file or pulling the disk out reveals nothing.
- **The key is managed for you.** Each OS account gets a random 256-bit key generated on first launch and stored in the **OS keychain** (Windows Credential Manager, macOS Keychain, Linux Secret Service). The keychain entry is named `com.libr-agent.db`. You never pick a password or handle a key file.
- **Hosts without a keychain** (Linux servers without Secret Service, containers) store the key in a 0600-permission file (owner read/write only) inside the app data folder.
- **Old unencrypted databases migrate automatically.** Data created before encryption was introduced is converted to an encrypted file on first launch, with verification. If anything fails, the original file is left untouched — no data loss.
- **Automatic database backups are encrypted.** The app snapshots the conversation database into a `backups` folder inside its data folder (five most recent kept). Those snapshots carry the same SQLCipher encryption and the same automatically managed key — no password is involved — and are readable by the owner only.
- **Settings and data exports ask for a password only with sensitive data.** The Migration export encrypts its archive with a password you set when "Include sensitive data" is on; with that option off the archive is a plain, unencrypted ZIP. Treat both as private files.
- **Session exports are plain files.** Markdown and ATIF exports contain the conversation text unencrypted. Keep them where only you can reach them.
- **Where data is stored** depends on the OS account:
  - Windows: `C:\Users\<account>\AppData\Roaming\com.fritzprix.libragent`
  - macOS: `~/Library/Application Support/com.fritzprix.libragent`
  - Linux: `~/.local/share/com.fritzprix.libragent`

---

## 5. Who protects what

| Protected thing                                 | Provided by                                                           | Threat it covers                               |
| ----------------------------------------------- | --------------------------------------------------------------------- | ---------------------------------------------- |
| Conversations and settings separated per person | OS account separation                                                 | Someone opening LibrAgent from another account |
| The screen while you are away                   | OS screen lock                                                        | A passing glance                               |
| Files on a lost or stolen PC                    | OS full-disk encryption                                               | Someone taking the whole machine               |
| The conversation database file                  | LibrAgent (SQLCipher)                                                 | Someone copying the database file directly     |
| Conversation database snapshots (`backups/`)    | LibrAgent (same SQLCipher key)                                        | Someone copying a snapshot file                |
| Exported archives and session files             | The user: a password on sensitive-data exports; plain files otherwise | Someone taking the exported file away          |
| Conversations in active use (memory, local API) | Nothing — not protectable                                             | Someone signed in to the same account          |

---

## 6. Honest residual risks

- **Workspace files stay unencrypted.** Agents work with code, documents, and images directly, so those files cannot be encrypted by the app. Folder-level protection belongs to the OS (folder permissions, home-directory encryption).
- **Active conversations are a blind spot.** Someone signed in to the same account can inspect memory or call the local API and read conversations while the app runs. At-rest encryption stops people who take the file away — not people who sit down at the account.
- **A forgotten export password** (used only on sensitive-data exports) means that archive can never be opened again. Plain session exports and plain archives are readable by whoever holds the file.
- The table above only holds while screen lock, FDE, and account separation are all on. The weakest one sets the limit.

---

## Quick checklist

1. [ ] Every person has their own OS account and signs in to it.
2. [ ] Screen lock with password re-authentication after sleep is on.
3. [ ] FileVault / BitLocker / LUKS (or home-directory encryption) is on.
4. [ ] LibrAgent encrypts conversations with no setup (keychain entry: `com.libr-agent.db`).
5. [ ] Automatic database snapshots are encrypted and owner-only; sensitive-data exports use a password; all exported files are kept somewhere private.
