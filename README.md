# Freefall for Linux

Ask for something in plain words and Freefall does it in your apps: it looks at the screen, decides on
the next clicks and keys, does them, and looks again. It works with the Codex or Claude Code
subscription you already have.

<p align="center">
  <img src="assets/chat.png" width="420" alt="The Freefall panel with a conversation about adding guests to a form">
  <img src="assets/models.png" width="420" alt="The model list, with Claude Code and Codex models and a switch for fast mode">
</p>
<p align="center">
  <img src="assets/bar.png" width="165" alt="The small bar shown while Freefall works, with the current step and a Stop button">
  <img src="assets/question.png" width="420" alt="Freefall asking before it adds Ada Lovelace to the guest list">
</p>

It is an unofficial Linux version of [Freefall](https://github.com/walidboulanouar/freefall) for macOS, and shares
its brain and protocol.

**It needs Hyprland 0.56 or newer with a Lua configuration.** On anything else, see
[Does it work on my computer?](#does-it-work-on-my-computer) and
[the prompt that lets a coding agent add your setup](#make-it-work-on-your-setup).
Type a task or use your desktop’s dictation shortcut. See [Freefall on Omarchy](OMARCHY.md) for setup and examples.

> [!WARNING]
> This is young software that uses your real apps and accounts, and models make mistakes. Start with Dry run or
> Guide mode, and keep an eye on it. Pressing Esc twice stops it.

## Does it work on my computer?

| | Works | Not yet |
| --- | --- | --- |
| Desktop | Hyprland 0.56 or newer, Lua configuration (`hyprland.lua`) | Hyprland with `hyprland.conf`, Sway, niri, KDE Plasma, GNOME, anything on X11 |
| Distribution | Arch Linux | Others should work when they have the [packages below](#1-install-what-it-needs), but nobody has tried |
| Processor | x86_64 | ARM is untested |
| Model | Codex with a ChatGPT plan, Claude Code with a Claude plan | API keys and local models are built in but have not been tried with a real account, see [Other models](#other-models) |

Tested with Hyprland 0.56.2, GTK 3.24.52, gtk-layer-shell 0.10.1, Python 3.14, Rust 1.99, Codex 0.177.3 and Claude Code
2.1.348.

How well it works in an app depends on whether the app shares its buttons and fields:

| App | Background mode | Drive mode |
| --- | --- | --- |
| GTK and Qt apps | Yes. `NO_AT_BRIDGE=1` in your environment hides the buttons of GTK 3 apps | Yes |
| Firefox | Yes, if it was started while Freefall was running | Yes |
| Chrome, VS Code and other Electron apps, such as Discord | Yes, when started with `--force-renderer-accessibility`. Without it only through keyboard shortcuts | Yes |
| Terminals | Through the keyboard | Yes |

## Set it up

### 1. Install what it needs

Rust 1.89 or newer, Python 3.11 or newer, GTK 3, gtk-layer-shell and libxkbcommon.

```sh
# Arch
sudo pacman -S --needed git rust python pkgconf gtk3 gtk-layer-shell libxkbcommon at-spi2-core

# Fedora (untested)
sudo dnf install git cargo python3 gcc pkgconf-pkg-config gtk3-devel gtk-layer-shell-devel libxkbcommon-devel at-spi2-core

# Debian, Ubuntu (untested)
sudo apt install git build-essential python3-venv pkg-config libgtk-3-dev libgtk-layer-shell-dev libxkbcommon-dev at-spi2-core
```

If your distribution has an older Rust, get it from [rustup.rs](https://rustup.rs).

### 2. Let it notice Esc and your mouse

Freefall stops when you press Esc twice, and in Drive mode when you touch the mouse or keyboard. It watches for that in
`/dev/input`, which your user can read only as a member of the `input` group. Without it, the two modes that act are
refused.

```sh
sudo usermod -aG input $USER    # then log out and in again
```

Every program you run can then read your keyboard and mouse, not only Freefall.

### 3. Install Freefall

```sh
git clone https://github.com/PushkarDesai-06/freefall-linux
cd freefall-linux
./install.sh
```

It is installed for you only, in `~/.local/bin/freefall` and `~/.local/share/freefall`, and tells you if something is
missing. To update, run `git pull && ./install.sh`. `./install.sh --remove` takes it away again and keeps your settings.

### 4. Sign in to a model

One of these is enough:

```sh
codex login     # Codex, with a ChatGPT plan
claude          # Claude Code, with a Claude plan
```

### 5. Check it

```sh
freefall doctor                 # what works, and what to do about the rest
freefall doctor --try codex:    # also asks the model one real question
```

### 6. Give it a key

Add this to `~/.config/hypr/hyprland.lua`, with any free key:

```lua
hl.bind("SUPER + A", hl.dsp.exec_cmd("~/.local/bin/freefall toggle"))

-- optional: start it with the desktop
hl.on("hyprland.start", function() hl.exec_cmd("~/.local/bin/freefall --hidden") end)
```

## Use

Start `freefall`, or press your key, and type into the panel. The three buttons under the text choose how it works, what
it may see, and the model. While it works, only a small bar is left, with the current step. The arrow on it shows all
steps so far.

Drag the six dots on the panel, bar or question to uncover a menu. Freefall remembers where you leave it.
If the agent targets a spot under the panel, Freefall blocks the action and moves the panel aside until the task ends.

| Key | In the panel |
| --- | --- |
| Enter | Start |
| Shift+Enter | New line |
| Up, in the empty box | Bring back what you asked before |
| Ctrl+N | New chat |
| Esc | Close a list, or hide the panel |

| Mode | What it does |
| --- | --- |
| Background | Works in your apps through their buttons and fields. Your mouse and the focused window stay yours. |
| Drive | Uses your real mouse and keyboard, so it can also drag, right click and draw. |
| Guide | Answers, points and draws on the screen. You do the clicking. |
| Dry run | Plans the steps and does nothing. |

The second button starts at "Active window". It shows the focused app when available.
Pick a named app to include its other windows, or "Whole screen" for tasks spanning multiple apps.
With Active window, “Open Calculator” can launch an installed app locally. “Open Calculator and type 123”
runs the next instruction in the verified Calculator window. Without `--app`, the CLI also uses Active window.

In Background, try “Move your pointer to the center of this window”, then “Click”. The orange pointer
marks visible targets during the task. Your physical pointer stays where you left it. In Drive, real mouse
actions share your pointer. See [how targeting works](OMARCHY.md#agent-pointer).

**To stop it, press Esc twice** or press Stop. In Drive mode, moving the mouse or pressing any key
stops it as well.

Freefall remembers the conversation, so you can go on with "now do the same for Bob" or "undo that", also after
changing the mode, app or model. It may ask you something back; your next message answers it. Press "New chat" to
start over. It also remembers what it noted from other windows, so "continue" after a stop picks up where it was. The
conversation and the notes are kept in memory only and are gone when Freefall quits.

From a terminal, in the same conversation:

```sh
freefall ask "add a guest called Ada" --app "Google Chrome"
freefall ask "and one called Bob" --app "Google Chrome"
freefall new
freefall ask "where do I change the theme?" --mode guide
freefall stop
```

## Workspaces

The planner is instructed to keep your current layout unless you request a change.
You can ask Freefall to give a window a workspace of its own. It moves only that
window, and only to a workspace with no windows on it. Your other windows stay where they are, and nothing is closed.

| | Background | Drive |
| --- | --- | --- |
| Give the window its own workspace | Yes. Your screen stays as it is, and Freefall keeps working in the window there | Yes, and the screen follows the window |
| Show another workspace | No | Yes, with "Whole screen" only |

Before it moves a window onto a workspace that already has your windows, which would make them smaller, it asks you and
names the apps there. With "Whole screen", the model is told which apps are on which workspace (their names, never the
window titles). With one app picked, it only hears how many other windows share that app's workspace.

It leaves a window where it is when moving it would move other windows too, as with a window in a group. It also moves
nothing when Hyprland does not say which windows are where. If a new workspace opens on another screen, the window goes
back to where it was.

## What leaves your computer

While it works, pictures of the active window, selected app or screen, the names of that app's buttons and
fields, the names of the apps on each workspace (with "Whole screen" only), and your conversation with Freefall go to the company of the model you chose: OpenAI for Codex, Anthropic for
Claude. Freefall asks before the first time for each. Nothing is sent while it is idle, and passwords in
password fields are left out of the text. They can still show in a picture if the app shows them.

## It asks before the final step

Freefall always asks before the step that sends a message or mail, posts, submits a form, books, pays or deletes,
also when you asked for exactly that. The question says what will happen, and each such step has its own question.
Three things watch for it: the model has to announce the step, buttons with names like "Send", "Submit" or "Delete" ask
whatever the model says, and so does Enter when your request is about a message or a form.

**Press Tab to allow**, or click Allow. The app you are in keeps the keyboard, and Tab does not reach it. While you are
typing, Tab stays yours: the "Tab" on the button is pale until you have not pressed a key for a second and a half. If you
gave Tab alone a shortcut in Hyprland, it is not offered.

It may also ask about a step it cannot judge, such as a button without a name. "Ask only at the end" says yes to
those until the task is over. Final steps still ask. Only `"confirm_risky": false` in `~/.config/freefall/app.json`
turns all of this off.

One gap is left: when an app hides its buttons and the model forgets to announce that it is about to click a send icon,
nothing else catches it.

## Other models

The model menu in the panel lists Claude Code and every Codex model your account can use, grouped by provider. "Default"
under Codex is the model in your own Codex settings. From a terminal, name a Codex model like this:
`freefall ask "open my notes" --model codex:gpt-6.2-sol`.

"Fast mode" next to Codex makes its models answer sooner and uses up your plan faster. It starts out as in your Codex
settings, and changing it here does not change those. Claude Code has no such switch here.

The brain also speaks to these, named as `vendor:model`:

| Vendor | Needs |
| --- | --- |
| `openai`, `anthropic`, `gemini`, `openrouter` | `OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `GEMINI_API_KEY` or `OPENROUTER_API_KEY` |
| `ollama`, `lmstudio`, `vllm` | The server running on its usual local port |
| `openai-compatible` | `FREEFALL_OPENAI_COMPATIBLE_BASE_URL`, and `OPENAI_COMPATIBLE_API_KEY` if it wants a key |

```sh
freefall doctor --try ollama:MODEL
freefall ask "open my notes" --model ollama:MODEL
```

The model has to understand pictures. Freefall must be started with the key in its environment. These are covered by
tests against stand-in servers only.

## Good to know

- In Background mode, scrolling presses Page Up and Page Down.
- Background mode cannot type characters your keyboard layout does not have, except into fields that
  accept text directly.
- Settings are in `~/.config/freefall/app.json`, the brain's log in `~/.local/state/freefall/brain.log`.

## Make it work on your setup

Everything that knows about the desktop is behind one Rust trait, so another desktop is a new backend and not a
rewrite. Clone the repository, open Codex, Claude Code or another coding agent in it, fill in the first lines, and
paste this:

````text
Make this repository, Freefall for Linux, work on my setup.

My setup
- Desktop or compositor, with version: <for example Sway 1.11, KDE Plasma 6.5, GNOME 49, i3 on X11>
- Session: <Wayland or X11>
- Distribution and processor: <for example Fedora 43, x86_64>
- What goes wrong today: <paste the output of ./install.sh and `freefall doctor`>

How it is built
- crates/core has the session, the safety and the privacy rules. It must stay free of desktop code.
- crates/core/src/desktop.rs has the `Desktop` trait. It is everything a desktop must provide. Read its comments first:
  they say what each method promises. crates/core/src/fakes.rs is the version the tests use.
- crates/app/src/linux/desktop.rs implements it for Hyprland, from these parts:
  - hypr.rs: windows, focus, stacking order, workspaces, shortcuts, and keys sent to a window in the background. Only
    for Hyprland.
  - wayland.rs: pictures through wlr-screencopy, single windows through hyprland-toplevel-export, and the mouse and
    keyboard through wlr-virtual-pointer and virtual-keyboard.
  - access.rs: buttons and fields through AT-SPI. It should work on every desktop, but check how it matches windows
    and places.
  - monitor.rs: Esc twice and the user taking over, from /dev/input. It relies on Freefall's own input never showing
    up there. Input made with uinput does show up, so it would have to be told apart.
  - tab.rs: Tab as a yes, with a Hyprland shortcut that exists only while a question is open. Without it, questions are
    answered with a click.
  - apps.rs, keys.rs, picture.rs, process.rs: mostly the same on every desktop.
- crates/app/src/worker.rs, doctor.rs and main.rs create the Hyprland backend directly. crates/app/src/ui uses
  gtk-layer-shell for the panel and the overlay.
- brain (Python) and protocol know nothing about the desktop, except for the backend's name. Leave them alone unless
  you can show that you must change them.

First find out, and tell me before you write code
1. If only the distribution, a package or a version is the problem, fix that and stop there.
2. Otherwise, look at what my desktop really offers, with wayland-info, its own control socket or D-Bus, and its
   documentation. Do not trust your memory or the hints below.
3. Make a table with one row per `Desktop` method: how you will do it here, or that it is not possible. Then say which
   of the four modes (Background, Drive, Guide, Dry run) will work, and let me agree to it.

Hints, to be checked
- Sway and other wlroots compositors, and niri: they have layer-shell, wlr-screencopy and the virtual mouse and keyboard,
  so wayland.rs may be usable as it is. Windows come from their own IPC. Single windows may need
  ext-image-copy-capture.
- KDE Plasma: it has layer-shell. Windows through KWin scripting over D-Bus, pictures and input through the desktop
  portals (ScreenCast, RemoteDesktop with libei).
- GNOME: no layer-shell, so the panel and overlay need another way. Windows need a small Shell extension, pictures and
  input go through the portals.
- X11: EWMH for windows, XComposite for pictures of single windows, XTEST for input, override-redirect windows or
  window types for the panel and overlay.
- Hyprland with hyprland.conf: only the places that use `eval` in hypr.rs need Lua. Look for the matching hyprctl
  dispatchers.

Rules you may not bend
- Keep Hyprland working. Pick the backend when the app starts, and keep the shared parts shared.
- Never weaken the safety rules to make something work: the question before the final step, Esc twice, taking over in
  Drive mode, the `Guard` that is checked right before every key and button, and the one-app privacy limit.
- If you cannot tell what is true, such as which window is on top or whether a field is a password field, return an
  error. Never guess.
- A workspace step moves only the one window it is given, and never closes anything. The rule that asks before it joins
  your windows lives in crates/core/src/session.rs, not in the desktop code.
- Background mode must never take the focus or move the mouse. If my desktop cannot send keys to a window in the
  background, return `needs_drive` from those methods. Do not focus the window for a moment.
- When only one app is shared, its picture may show only that app's own pixels. Do not cut it out of a picture of the
  whole screen.
- Use only the error codes in `x-client-errors` in protocol/freefall-protocol.v1.json.
- A mode that cannot work has to be refused with a clear reason, and `freefall doctor` has to say what is missing.

Test it
- python3 -m venv brain/.venv && brain/.venv/bin/pip install -e 'brain[dev]' && brain/.venv/bin/pytest brain
- cargo test --workspace && cargo clippy --workspace --all-targets && cargo fmt --check
- `cargo run --example probe windows` and the other commands in crates/app/examples/probe.rs try one ability at a time.
- Try clicking and typing only in a nested or separate session, or in a small test window you opened yourself. Never in
  my own windows, and never send, submit, buy or delete anything real.
- Try each mode without AI first: `--model fake:demo` for Dry run, and `--model fake:` with your own steps in the file
  that FREEFALL_FAKE_SCRIPT_FILE names for the others (see brain/src/freefall/providers/fake.py). Then run one task with
  my real model, after asking me.

When you are done, update install.sh, `freefall doctor` and the tables in README.md, and tell me what works, what does
not, and what you could not test.
````

If you get it working, a pull request is welcome. Say which versions you tried it with.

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
