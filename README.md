# Paddock

**Every repo's Claude Code and Codex agents in one window, with a sound the moment one stops.**

Run agents in several repos and you only learn one has finished when you tab through terminals to find it, and it sat idle until then. Paddock is a terminal app that lists every repo's agents in one window and tells you. When a Claude account runs low, switch accounts in the same tab and the conversation continues.

**[Download for macOS or Windows](#install)** · Free app, MIT license

[![One window: repos and agents on the left, the agent's terminal in the middle, the file it just wrote on the right, and each account's usage at the bottom](docs/paddock-demo.gif)](https://youtu.be/f1G04Br991g)

*Click the demo to watch it with sound. The demo and screenshots show example projects, sample usage numbers and scripted agents; the demo's alert sound and music were added in editing.*

## Why Paddock

### 1. Every agent in one list, with a sound when one stops

When an agent you aren't watching stops, **a sound plays and a green dot marks its repo and terminal**. Run `claude` or `codex` in a Paddock terminal as usual and its repo joins the sidebar. ([How a stop is detected](docs/settings.md#stop-alerts): the output goes quiet, so a silent build counts too.)

![Paddock's sidebar: shop-api's Claude and docs-site's Codex have stopped and show green dots; web-app's Claude is still working](docs/stopped-agents.png)

### 2. Open the files they changed

Changed files are **marked M or U in the file tree and open beside the terminal**, so you check the work and type the next instruction without leaving the window.

![Changed files marked M and U in the file tree, with Cart.tsx open beside the agent's terminal](docs/files-changed.png)

### 3. See every account's usage

Keep several Claude, Codex and Antigravity accounts, each signed in through its own CLI. **Each account's usage** (5-hour and weekly; weekly for Antigravity) shows in the status bar once an agent on it has replied, as its CLI reports it.

![The status bar shows each Claude and Codex account's 5-hour and weekly usage](docs/accounts-usage.png)

### 4. Switch accounts when one runs low

#### 4-1. Start a new conversation

Pick an account from the account button at the top right and **New conversation…** opens a new tab in the same folder under it. The old tab stays as it is. This works for Claude, Codex and Antigravity accounts.

![Top: Claude · Personal is at 91% of its 5-hour usage and New conversation… lists the accounts to open a new terminal with. Bottom: a new Claude · Work tab with a fresh conversation next to the Personal tab](docs/accounts-new.png)

#### 4-2. Continue the same conversation (Claude, Antigravity)

**Pick another Claude account instead and the same tab continues the same conversation under it.** A request Claude was still answering must be sent again.

**Antigravity works the same way, with one extra step: Paddock copies the conversation to the other account.** Antigravity keeps conversations inside each account's own folder, so after the old Antigravity has stopped Paddock copies that conversation (its history and the files it made) into the chosen account's folder, then reopens it there with `agy --conversation`. Your original is never changed, and nothing is copied while the chosen account has this conversation open or a newer copy of it; the chosen account must already be signed in. If the chosen account already has an older copy, it is replaced and the old copy is kept in that account's `paddock-transfer` folder (one generation). Sign-in tokens are never copied. This works on Linux and in WSL accounts, not for Windows-native Antigravity. Codex isn't supported yet: in our tests its sub-agents didn't carry over to another account, so for Codex use 4-1 and `codex resume` reopens the old conversation.

![Top: Claude · Personal is at 91% of its 5-hour usage and the Accounts menu offers Claude · Work to continue this conversation. Bottom: the same tab now runs under Work with the same conversation and 12% used](docs/accounts-continue.png)

**Memory** in the status bar warns once it passes 90%, naming the terminal using the most, so you can stop it before WSL or Windows runs out. It only warns; nothing is stopped for you. Turn on [Memory notice](docs/settings.md#telling-agents-when-memory-is-low) and Claude Code agents are told too, so they hold off on heavy builds.

No project setup: your logins and skills stay as they are.

**vs. other tools:** no worktrees to manage, Claude Code and Codex side by side, macOS and Windows alike.

**vs. tmux:** Paddock alerts without scripts or key bindings; tmux keeps agents running after you close it, Paddock's stop when you quit (resume with `claude --resume` or `codex resume`).

**Private:** Paddock collects nothing: no telemetry, no account, no server of its own, so your code and conversations are never used to train an AI. Its only outside connections are [Open VSX](https://open-vsx.org), to look up extensions, and Google, to download a spell-check dictionary; neither is sent your code, terminals or conversations. It never stores or sends your credentials; to tell accounts apart it only reads the account id from each CLI's own login file. Agents are the official CLIs, signed in by you; what they send follows Claude's or Codex's own terms.

## Install

| System | File |
| --- | --- |
| macOS (Apple Silicon) | [Paddock-mac-arm64.dmg](https://github.com/YoungJaeChoung/paddock/releases/latest/download/Paddock-mac-arm64.dmg) |
| macOS (Intel) | [Paddock-mac-x64.dmg](https://github.com/YoungJaeChoung/paddock/releases/latest/download/Paddock-mac-x64.dmg) |
| Windows, including WSL | [Paddock-win-x64.exe](https://github.com/YoungJaeChoung/paddock/releases/latest/download/Paddock-win-x64.exe) |

The app installs as **Paddock Native**. The last Electron version is [v0.1.3](https://github.com/YoungJaeChoung/paddock/releases/tag/v0.1.3); its code is kept at the tag `electron-final`.

Linux: no installer yet; [build from source](docs/building.md).

The installers aren't code-signed yet, so your system warns on first run:

- **macOS 15 or later:** open the app once, then choose **Open Anyway** in System Settings → Privacy & Security. Earlier macOS: Control-click the app and choose **Open**.
- **Windows:** in SmartScreen, choose **More info → Run anyway**.

[Settings and details](docs/settings.md) · [Build from source](docs/building.md) · [MIT License](LICENSE)

Icons are [VS Code codicons](https://github.com/microsoft/vscode-codicons) (© Microsoft Corporation, CC-BY-4.0); see [the notice](native/crates/paddock-app/assets/icons/CODICONS-LICENSE).
