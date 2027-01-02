---
title: Devices
description: 'Pair other devices, manage remote control permissions, import model settings, and configure relay settings.'
---

# Devices

Open **Devices** in the sidebar to pair this computer with other LibrAgent devices and control what each paired device can do remotely.

---

## Pair a device

To link two devices, generate a one-time pairing ticket on one device and enter it on the other.

1. On the first device, open **Devices → Pair a device** and select **Generate pairing ticket**.
2. Select **Copy ticket** to copy the text. The ticket expires after 5 minutes.
3. On the second device, paste the ticket into **Ticket from another device** and select **Pair**.
4. After pairing finishes, both devices appear in **Paired devices**.

---

## Import model settings

Right after pairing, both devices ask if you want to import model and provider settings from the other device.

- Select **Import settings** to preview missing entries and conflicts before making any changes.
- **Include API keys** is checked by default. Clear it if you do not want to copy keys.
- Each conflict defaults to **Keep local**. Switch individual items to **Overwrite** if needed.
- Nothing changes until you select **Import**. Closing the dialog or selecting **Cancel** leaves your current settings untouched.

---

## Manage device permissions

In **Paired devices**, check each device's **Online / Offline** status and adjust its permissions:

- **Allow remote control**: Lets that device start sessions and assign work on this computer.
- **Maximum execution mode**: Caps the highest approval mode a remote session can use (**Normal**, **YOLO**, or **Full Auto**).
- **Workspace path (optional)**: Restricts remote sessions to a specific folder. Changes save when the field loses focus.
- **Revoke**: Removes the paired device and ends trust.

> [!NOTE]
> A device marked offline may still be running remote sessions it started earlier. Its status updates when it comes back online.

---

## Relay connections

By default the app uses built-in public relays, so your devices can connect even when they are on different networks.

### LAN only

To skip public relays, turn on the **LAN only (no public relays)** switch in the relay card on the Devices page. Devices then connect directly over your local network only.

### Custom relay URL

To route connections through your own relay server, enter its address under **Custom relay URL** and select **Save**.

- Save an empty field to clear the custom relay URL.
- A custom relay URL takes priority over the LAN-only setting.
- Relay setting changes do not apply to the running connection; they take effect after you restart the app.

---

## Related

- [Sessions](sessions.md)
- [Sub-agents](sub-agents.md)
- [Built-in Tools](builtin-tools.md)
