# Freefall for Linux

Ask for something in plain words and Freefall does it in your apps: it looks at the screen, decides on
the next clicks and keys, does them, and looks again. It works with the Codex or Claude Code
subscription you already have.

It is a Linux version of [Freefall](https://github.com/walidboulanouar/freefall) for macOS, and shares its brain and protocol.

**It needs Hyprland 0.56 or newer with a Lua configuration.** Other desktops are not supported yet.
There is no voice: you type what you want.

## Install

```sh
./install.sh
```

This builds the app and installs it for you only: `~/.local/bin/freefall` and `~/.local/share/freefall`.
It needs Rust, Python 3.11, GTK 3 and gtk-layer-shell, and tells you which of them is missing.
`./install.sh --remove` takes it away again.

Then sign in to at least one of these, if you have not yet:

```sh
codex login     # Codex, with a ChatGPT plan
claude          # Claude Code, with a Claude plan
```

`freefall doctor` checks everything, sign-ins included.

## Use

Start `freefall` and type into the panel. To open it with a key, add this to your Hyprland configuration:

```lua
hl.bind("SUPER + A", hl.dsp.exec_cmd("~/.local/bin/freefall toggle"))
```

| Mode | What it does |
| --- | --- |
| Background | Works in your apps through their buttons and fields. Your mouse and the focused window stay yours. |
| Drive | Uses your real mouse and keyboard, so it can also drag, right click and draw. |
| Guide | Answers, points and draws on the screen. You do the clicking. |
| Dry run | Plans the steps and does nothing. |

"Only (app)" limits what Freefall may see and use to the windows of one app.

**To stop it, press Esc twice** or press Stop. In Drive mode, moving the mouse or pressing any key
stops it as well. Freefall watches for this in `/dev/input`, which your user can read only as a member of
the `input` group; without that the two modes that act are refused.

Freefall remembers the conversation, so you can go on with "now do the same for Bob" or "undo that", also after
changing the mode, app or model. It may ask you something back; your next message answers it. Press "New chat" to
start over. The conversation is kept in memory only and is gone when Freefall quits.

From a terminal, in the same conversation:

```sh
freefall ask "add a guest called Ada" --app "Google Chrome"
freefall ask "and one called Bob"
freefall new
freefall ask "where do I change the theme?" --mode guide
freefall stop
```

## What leaves your computer

While it works, pictures of the screen (or of the one app you picked), the names of that app's buttons and
fields, and your conversation with Freefall go to the company of the model you chose: OpenAI for Codex, Anthropic for
Claude. Freefall asks before the first time for each. Nothing is sent while it is idle, and passwords in
password fields are left out of the text. They can still show in a picture if the app shows them.

## It asks before the final step

Freefall always asks before the step that sends a message or mail, posts, submits a form, books, pays or deletes,
also when you asked for exactly that. The question says what will happen, and each such step has its own question.
Three things watch for it: the model has to announce the step, buttons with names like "Send", "Submit" or "Delete" ask
whatever the model says, and so does Enter when your request is about a message or a form.

It may also ask about a step it cannot judge, such as a button without a name. "Ask only at the end" says yes to
those until the task is over. Final steps still ask. Only `"confirm_risky": false` in `~/.config/freefall/app.json`
turns all of this off.

## Good to know

- **Chrome, VS Code and other Electron apps** hide their buttons unless they are started with
  `--force-renderer-accessibility`. Without it Background mode can only use their keyboard shortcuts;
  Drive mode works.
- **Firefox** shares its buttons if it was started while Freefall was running.
- `NO_AT_BRIDGE=1` in your environment hides the buttons of GTK 3 apps.
- In Background mode, scrolling presses Page Up and Page Down.
- Background mode cannot type characters your keyboard layout does not have, except into fields that
  accept text directly.
- Settings are in `~/.config/freefall/app.json`, the brain's log in `~/.local/state/freefall/brain.log`.

## How it is built

| Part | Where |
| --- | --- |
| The app: panel, overlay, commands, Hyprland, AT-SPI and Wayland | `crates/app` |
| The session with the brain, safety and privacy rules, no desktop code | `crates/core` |
| The brain: planning, models, the safety gate (Python) | `brain` |
| The messages between app and brain | `protocol` |

```sh
python3 -m venv brain/.venv && brain/.venv/bin/pip install -e 'brain[dev]'
brain/.venv/bin/pytest brain
cargo test --workspace
cargo run
```

## License

MIT, like the original. See [LICENSE](LICENSE).
