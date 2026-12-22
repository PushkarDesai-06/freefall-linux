# Freefall on Omarchy

Follow the [installation and sign-in steps](README.md#set-it-up) first. The panel reads the current Omarchy palette at startup. On other Hyprland setups it falls back to the built-in colors.

## Shortcut

If Alt+A is free, add this example to `~/.config/hypr/bindings.lua` and reload Hyprland. Use your existing binding if you already have one.

```lua
o.bind("ALT + A", "Freefall", os.getenv("HOME") .. "/.local/bin/freefall toggle")
```

Choose your provider in the model menu. For Codex, use the ChatGPT sign-in described in the README.

## Running a task

1. Focus the window you want to work in and press **Alt+A**. Check the app shown next to **Active**.
2. Type a task or hold **F9** if you have configured Omarchy dictation. Press **Enter**.
3. On first use, review the provider sharing prompt and the separate Drive input prompt. While working, the planner can send window images, app text and your conversation to the selected provider. Keep sensitive content out of view. Use **Ctrl+N** for a fresh conversation when changing tasks.
4. Use **Stop** or press **Esc twice** to interrupt. In Drive you can also move the mouse or press a key. Supervise actions, especially in apps that hide button labels.

The default scope binds the task to a Hyprland window ID and process. A missing window never expands the capture to the screen. If focus changes from the preview before an in-window task starts, reopen the panel on your intended window. The app menu offers broader access for separate dialogs or tasks across apps. Select **Active window** again afterwards. A terminal request with no `--app` follows the same rules.

## Opening apps

In **Active window**, type “Open Blender”, “Launch Calculator” or “Start Files”. Freefall looks up the desktop entry locally and reuses a running window when possible. Drive brings it forward. Background reports its workspace and leaves focus management to Hyprland. Simple launches need no screenshot or planner call.

For two steps, try “Open Calculator and type 123”. Freefall checks which window belongs to Calculator before it sends the next instruction there. Picking a specific app manually or passing `--app` keeps that restriction in place. Guide and Dry run never launch apps. For tasks that need several apps at once, choose **Whole screen**.

## Agent pointer

![Freefall pointer over the test button](assets/omarchy-pointer.png)

Choose **Background** to keep control of your mouse. The orange pointer appears during a task when Freefall has a visible target. Opening the panel, launching an app and using a keyboard shortcut do not create a pointer. It disappears when the task finishes, fails or stops.

For an explicit coordinate, Freefall preserves that point inside the control. For a named accessibility control it uses the center of its visible bounds. Freefall waits for the pointer to arrive, then checks the control again before acting. If an accessibility control moves during that check, Freefall cancels the action. The pointer is a visual indicator. The application receives the action through its accessibility interface or the appropriate desktop input method.

Try “Move your pointer to the center of this window” or “Move your pointer to the top right”. Background leaves your physical cursor alone. A subsequent “Click” can use the last explicit Freefall position in the same window. If the app moves, first position the Freefall pointer again. Prefer asking for a control by name.

Background uses accessibility actions and window-specific shortcuts. For canvas work in Blender and apps without accessible controls, select **Drive**. You will still see the labeled Freefall marker, but actual pointer input and dragging share the desktop mouse. Move the mouse or press Esc twice to take over.

Omacast keeps a transparent layer mapped when closed. Freefall checks the owning Quickshell instance before treating that layer as transparent. Open or unresponsive launchers remain protected.

In Brave, try “Open YouTube in the current Brave browser.” Freefall recognizes simple site requests and uses a new tab through the same checked input path. More complex instructions go to the planner. Background mode can send shortcuts to Brave even when Chromium hides its buttons. Drive also supports pointer actions.

## Checking your setup

Run `freefall doctor` for the local checks. The optional `freefall doctor --try codex:` also sends a synthetic image to Codex. It does not exercise real Drive input. After changing the theme, restart Freefall when idle to pick up the new colors.
