---
title: Voice chat
description: Bridge Discord, TeamSpeak, or Matrix voice channels to and from radio audio.
---

```patch
[channel] NFM : Repeater input
[io] Voice chat : Account and channel
[encoder] NFM encoder : Audio FX + limiter
[output] Transmitter : Arm, level & timeout
[source] Device : Use = Send or Both

NFM --audio--> Voice chat
Voice chat --audio--> NFM encoder
NFM encoder --baseband--> Transmitter
Transmitter --transmit--> Device
```

## Accounts

Configure accounts in **Library → Accounts** (server-wide, shared across workspaces). Voice chat uses Discord, TeamSpeak, and Matrix accounts:

| Kind | Fields |
|---|---|
| **Discord** | Bot token (needs **View Channel**, **Connect**, **Speak**; **Change Nickname** if nickname set) |
| **TeamSpeak** | Address, optional password, nickname (server generates identity; **Clear** removes password) |
| **Matrix** | Homeserver, user, login, optional recovery key ([Matrix](#matrix)) |

Name and nickname changes apply live; other changes reconnect.

## Voice chat node

| Setting | Meaning |
|---|---|
| **Account** | Chat account to use |
| **Channel** | Discord voice channel ID, TeamSpeak channel name/path (empty = default), or Matrix room ID/alias |
| **Allowed** | Allowed speaker IDs (Discord user IDs, TeamSpeak UIDs, Matrix `@user:server`). Empty = anyone; unknown IDs are blocked |
| **From channel** | Chat audio sent toward radio |
| **To channel** | Radio audio sent toward chat |

Both directions support **Send** (**Voice activity** or **Continuous**), **Level**, and **Hang**.

## Matrix

Use a dedicated bot account on a homeserver with MatrixRTC and `lk-jwt-service`:

- **Login:** **Token** is for event output only; **Password** and **OAuth** are for voice.
- **OAuth:** click **Sign in** in Accounts and approve the link.
- **Recovery key:** required if the account already uses cross-signing.
- **Channel:** room ID or alias; the bot auto-accepts room invites.
- Media connects to LiveKit over UDP (TCP fallback, no TURN).

## Gateway

Wire channel `audio` → Voice chat, and Voice chat `audio` → Encoder → Transmitter.

- One voice channel per node.
- The node stays connected while on the canvas, wired or not.
- Continuous **From channel** holds an armed Transmitter keyed.
