# Paddock settings and details

Open settings with `Ctrl+,` (macOS `Cmd+,`) and search for `paddock`.

- **Agent permission prompts** (`paddock.agents.permissions`): how Claude, Codex and Antigravity started from **Accounts** handle permission prompts. `ask` (default) asks before each tool use. `allowSkip` lets Claude switch to skipping prompts inside the session with Shift+Tab. `skip` starts Claude with `--dangerously-skip-permissions` Codex with `--dangerously-bypass-approvals-and-sandbox` and Antigravity with `--dangerously-skip-permissions`, so agents change files and run commands without asking — use it only in folders you can restore. Agents you start by typing `claude`, `codex` or `agy` follow their own settings.
- **Done sound** (`paddock.agentDoneSound`): turn the stop sound off.
- **Memory notice** (`paddock.agents.memoryNotice`, off by default): tell Claude Code agents when memory is low. See [Memory](#memory).
- **Agent status** (`paddock.agents.statusHook`, on by default): let Claude Code report its own status in WSL terminals. See [Stop alerts](#stop-alerts).
- **Next waiting terminal** (`paddock.shortcuts.nextWaiting`, `ctrl+tab` by default): the key that takes you to a terminal waiting for you. See [Waiting terminals](#waiting-terminals).

## Accounts and usage

Keep several Claude, Codex and Antigravity accounts, each signed in through its own CLI. Every account terminal (Claude, Codex and Antigravity) clears the variables that pick a login behind the account's back — API keys such as `ANTHROPIC_API_KEY`, `OPENAI_API_KEY` and `GEMINI_API_KEY` among them — so the account's own sign-in is the one used. After an account's first reply, its 5-hour and weekly usage shows in the status bar; an Antigravity account shows the weekly usage its CLI reports. The numbers are what each CLI reports — Claude Code through its status line, Codex through its own limit query, Antigravity through `agy usage` — not read from your login. Turn each tool's usage on or off in Quick settings (`paddock.statusBar.agy` for Antigravity). In a terminal where Claude Code is running, choosing another Claude account from **Accounts** stops that Claude and reopens the same conversation under the new account in the same tab; the saved conversation is reloaded, so a request Claude was still answering has to be sent again. Antigravity does the same in Linux and WSL terminals after copying the conversation into the chosen account's folder (the original is never changed, a signed-in account is required, and an older copy there is kept once in its `paddock-transfer` folder). Windows terminals outside WSL ask you to exit Claude first. Choosing **New conversation…** starts a fresh one instead. Codex isn't supported yet: in our tests an ordinary conversation resumed under another account, but its sub-agents did not carry over. A Codex account opens a new terminal in the same folder; go back to the old conversation with `codex resume`. Windows-native Antigravity isn't supported: an Antigravity account there opens a new terminal in the same folder.

### Antigravity accounts

An Antigravity (`agy`) account has its own folder, `agent-profiles/<id>/agy` in Paddock's config folder, and Paddock tells `agy` about it with the launch argument `--gemini_dir=<folder>` instead of an environment variable. The argument is an undocumented flag of `agy` that does not appear in `agy --help`, so a future `agy` version may change it. In the account's terminal `agy` is a shell function that adds the argument, so typing `agy` again later uses the same account. A new account starts signed out: sign in once through `agy` in its terminal. Your default `~/.gemini` sign-in and settings stay with the default CLI and do not move into accounts. The folder is added only by that shell function, so an `agy` started from a subshell or script inside the account terminal (`bash -c`, tmux and the like) runs as the default account (`~/.gemini`), not as the account.

An Antigravity account cannot be opened in the Electron Paddock (any version before v0.2.0, including the installed one): once any account of a tool other than Claude or Codex exists, that version fails to read the whole account list, Claude and Codex accounts included. Use the native Paddock for these accounts and sign in with `agy` in the new terminal.

We checked this on WSL and Linux only. The launch argument, `--log-file NUL` for usage reads, and where Windows and macOS keep the sign-in token are untested there.

### What accounts share

A Paddock account is a separate sign-in, not a separate setup. Each time you open an account terminal Paddock brings its folder in line with your default Claude Code or Codex folder:

- **Linked:** `settings.json` (Claude) and `config.toml` (Codex), plus `commands`, `agents`, `hooks`, `rules`, `skills`, `CLAUDE.md`, `keybindings.json` (Claude) and `prompts`, `rules`, `AGENTS.md`, `hooks.json` (Codex). `/model`, `/theme` and permission answers made in any account land in one file. If your own settings file already is a link into a dotfiles repository, accounts link straight to the repository file. An account's earlier `settings.json` or `config.toml` is kept next to it as `*.paddock-backup`.
- **Merged by name:** the MCP servers and folder trust answers in `~/.claude.json`. Servers you add in the default appear in every account; servers an account adds stay in that account; a server you remove from the default disappears from accounts that never changed it. Sign-in state and everything else in that file is left alone.
- **Not shared:** sign-in, conversations, caches and plugins stay with each account.
- **Windows without developer mode** cannot make file links, so Paddock copies `settings.json` and `config.toml` again at each launch and says so.
- **Paddock's own settings** (the usage status line and the memory notice) are not part of any of these files. They live in `claude/flag-settings.json` in Paddock's config folder and reach Claude Code with `--settings`, so they never travel between computers with your settings. In ordinary terminals a small launcher in front of `claude` adds the flag; on Windows with WSL, Paddock asks once whether it may add one marked line to the WSL `~/.bashrc` for the same effect (`paddock.wsl.claudeLauncher`).

## Memory

The status bar's **Memory** gauge shows the fuller of Windows and WSL memory. The first time it passes 90% a warning names the terminal using the most (with a button to go to it); it re-arms after use falls below 80%. Paddock only warns: it never stops an agent or blocks a command. Hover the gauge to see the largest terminal and WSL's swap use. When WSL leaves Windows under 8 GB or has no swap, the hover text points at the `memory=` and `swap=` lines of `.wslconfig` to fix. Hide the gauge in Quick settings.

### Telling agents when memory is low

Turn on `paddock.agents.memoryNotice` and Paddock adds one `PreToolUse` hook to its own Claude Code settings file, `claude/flag-settings.json` in Paddock's config folder. Paddock hands that file to Claude Code with `--settings` in its account terminals and, through a small `claude` launcher placed first in `PATH`, in other terminals it opens. While available memory is below `paddock.agents.memoryNoticeMinimumMb` (default 4096), the hook adds one sentence to the agent's context asking it to postpone heavy work such as builds, test runners and browsers, or to tell you first. It never blocks a command or stops an agent.

- **When it arrives:** with the result of a `Bash`, `Agent` or `Task` call, so it shapes the agent's next step, not the call that triggered it.
- **Where it works:** WSL, Linux, and accounts that run in WSL. The hook reads `/proc/meminfo`, so macOS and Windows-native Claude are not covered.
- **Your own settings stay:** Paddock never writes to your `settings.json`; Claude Code merges the hook with your own hooks when it starts. (Older Paddock versions did write entries there; the first start of a newer one removes exactly those entries and tells you which file changed.)
- **Turning it off** removes the entry from Paddock's settings file and quiets agents that are already running. Turning it on reaches agents started afterwards.
- **Codex:** not covered yet.

## Stop alerts

An agent you aren't watching is marked when it has printed for at least 5 seconds and then goes quiet for 3: a short sound plays and a green dot marks its repo and terminal. Open it and the dot clears. When the agent reports its own status (Claude Code and Antigravity do, through the terminal's program-status signal), Paddock uses that instead: the dot marks a finished response or an agent waiting for your approval, and a long build that prints nothing does not count as a stop. For an agent that doesn't report, Paddock watches the terminal's output, so the dot means "stopped": read the last lines to see whether it finished or is waiting for your answer, and a long build step that prints nothing also counts as a stop.

### Where the status comes from

- **Antigravity:** Paddock sets `AGY_CLI_OSC7501=on` in every terminal it opens, which makes `agy` print its working, waiting-for-approval and finished states itself. To turn it off, put `export AGY_CLI_OSC7501=off` in your shell's startup file; your setting wins over Paddock's.
- **Claude Code in WSL:** `paddock.agents.statusHook` (on by default) adds hooks to Paddock's own Claude Code settings file, `claude/flag-settings.json` in Paddock's config folder, the same file the [memory notice](#telling-agents-when-memory-is-low) uses. Each hook reads only three things from Claude Code: the event name, the kind of notification and the tool name. Your own `settings.json` is not touched. Account terminals get it right away; in an ordinary WSL terminal it applies only while `paddock.wsl.claudeLauncher` is on. It reaches agents started after the change. Turn it off in Quick settings (**Agent status**).
- **Other agents:** Paddock keeps watching the terminal's output, as above.

![While web-app's agent keeps working, shop-api's agent stops: a green dot appears on shop-api, clicking its terminal clears the dot, and the next instruction is typed](stop-alert.gif)

## Waiting terminals

A terminal is waiting when its agent asks for permission or an answer, or when it stopped with an error or finished while you weren't looking. The button at the right end of the tab bar shows how many are waiting and the key.

- **Go:** press the key (`Ctrl+Tab`) or click the button. Permission requests, questions and errors come first, then finished ones; within each group the one that has waited longest comes first. Press again to skip to the next one.
- **Come back:** once you answer, Paddock takes you back to the tab or file you started from, a moment later. With nothing left to visit, the same key takes you back.
- **Stay:** typing anything else after your answer cancels that return. Moving to another tab yourself ends the visit, and so does an open menu or dialog at the moment of returning. If you are using another app, Paddock restores the selection without bringing its window forward.
- **Change the key:** Quick settings, **Next waiting terminal**: click the key, then press the new one (Esc cancels). Keys the terminal, the system or Paddock already uses are refused.

## Layout

Quit and reopen: repos, terminals, tab order and splits return. Closing a terminal asks first. Agents stop when you quit Paddock.
