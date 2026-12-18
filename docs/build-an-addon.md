# Build an add-on

A step-by-step guide for writing your first CodeShellManager add-on. Each step ends with an add-on
you can enable and use. The finished files are in [addons/examples/](addons/examples/):

| Step | You build | Folder |
|---|---|---|
| 1 | The folder, and the edit, reload, enable loop | (any) |
| 2 | A launch profile for Aider, with status rules, a run command and slash presets | [tutorial-aider](addons/examples/tutorial-aider/) |
| 3 | A colour theme | [tutorial-theme](addons/examples/tutorial-theme/) |
| 4 | Palette commands in both packs | (the same two) |
| 5 | A program that adds its own tools, in plain Node.js | [tutorial-notes](addons/examples/tutorial-notes/) |
| 6 | A screen for that program | (the same) |
| 7 | Testing, debugging and sharing | |

This guide shows how. [addons.md](addons.md) is the reference: every field, rule and limit. Each
step links to the part of it that step uses.

There are two kinds of add-on:

- A **pack** (`kind = "pack"`) is data only: launch profiles, run commands, slash presets, palette
  commands and themes. It runs no code of its own. Steps 1 to 4.
- A **process** add-on (`kind = "process"`) is a program CodeShellManager starts. It adds tools,
  and can add screens. Steps 5 and 6.

## Step 1: The folder and the loop

### Where add-ons live

An add-on is a folder in the `addons` folder beside `state.json`, with an `addon.toml` in it. The
folder name must be the add-on's id: 1 to 64 characters, `a-z`, `0-9` and `-`.

| System | Add-ons folder |
|---|---|
| Windows | `%AppData%\CodeShellManager2\addons\` |
| macOS | `~/Library/Application Support/CodeShellManager2/addons/` |
| Linux | `~/.local/share/CodeShellManager2/addons/` |

**Settings > Add-ons > Open folder** creates the folder and opens it. With `--config-dir DIR` (or
`CSM_CONFIG_DIR`) it is `DIR/addons/`. See [Where add-ons live](addons.md#where-add-ons-live).

### Use a test instance

Write add-ons against a separate copy of the app, so your real sessions are never involved:

```sh
codeshell --config-dir ~/csm-addon-test
```

It starts empty and keeps its state, add-ons and logs in that folder. Put your add-on in
`~/csm-addon-test/addons/<id>/`.

`--clean` does not work for this: a `--clean` run reads no add-ons at all.

### The smallest add-on

Create `~/csm-addon-test/addons/hello/addon.toml`:

```toml
[addon]
id = "hello"
name = "Hello"
version = "0.1.0"
api = 1
kind = "pack"
```

`id`, `name`, `version` (a semantic version), `api` (1) and `kind` are required.

Open **Settings > Add-ons** and press **Reload**. The row reads `Hello 0.1.0`, `pack · disabled`,
`not enabled yet`. Press **Enable…**: the dialog lists what the add-on adds (nothing yet), then
**Enable** turns it on. It now reads `pack · enabled`.

### The loop

1. Edit `addon.toml`.
2. Press **Reload** in Settings > Add-ons. A change is read when you reload (or when the app
   starts). One exception: while an add-on with themes is enabled, its `addon.toml` is checked
   every second, so saving an edit there turns it off at once, without Reload.
3. The add-on is off again, with the message `the file changed since you enabled it; review it
   and enable it again`. Enabling stores a digest of the exact file you approved, so any change
   needs a new approval. Press **Enable…** again.
4. Look at the row for problems.

The one exception is a theme: while an add-on is enabled, a change to its `[[theme]]` tables is
picked up within about a second and it stays enabled (step 3).

### Where errors show

- **The whole add-on fails** when the TOML does not parse, `[addon]` or one of its required fields
  is missing or wrong, or the folder name is not the id. The row reads `error`, with the reason,
  for example ``the folder is `hello2` but the id is `hello`; they must match``.
- **One entry is skipped** when it is malformed: a bad argv token, a bad regex, an unknown
  status. The rest still loads, and the row lists each one as `Skipped: <where>: <why>`, for
  example `Skipped: [[profile]] #1: ...`.
- **An unknown key inside most tables is not reported.** `agrs = [...]` instead of `args` is
  simply ignored. (Unknown tables, and unknown keys in a `[[theme]]`, are reported.) If something you wrote has no effect, check the spelling.

See [Errors: whole add-on or one entry](addons.md#errors-whole-add-on-or-one-entry).

### The same from the command line

Every button above is a tool, so `csm` can do it too ([cli.md](cli.md)). `csm` talks to the
installed app's usual instance by default; point it at your test instance with `--instance` and
that instance's `state.json`:

```sh
csm --instance ~/csm-addon-test/state.json addon-reload
csm --instance ~/csm-addon-test/state.json addon-list --json
```

`addon-list --json` prints each add-on's `state`, `message`, `problems`, `version` and `digest`,
and what it contributes. To enable from the command line, pass the version and digest it shows
(the same check the dialog makes):

```sh
csm --instance ~/csm-addon-test/state.json addon-enable --id hello --version 0.1.0 --digest <digest>
```

`csm doctor` checks the install and the MCP registrations, not add-ons.

## Step 2: A launch profile

This pack starts [Aider](https://aider.chat), a terminal coding agent, and tells CodeShellManager
how to read its screen. Create `addons/tutorial-aider/addon.toml`:

```toml
[addon]
id = "tutorial-aider"
name = "Aider (tutorial)"
version = "0.1.0"
description = "Launch Aider with status detection, a pytest run command and two Aider slash commands."
api = 1
kind = "pack"
author = "CodeShellManager tutorial"
homepage = "https://aider.chat"

[[profile]]
name = "aider"
argv = ["aider"]
args = ["--no-auto-commits"]
resume = "re-run"
status = [
  { match = '\(Y\)es/\(N\)o[^\n]*$', status = "needs_you_approval" },
  { match = 'Waiting for [^\n]*$', status = "working" },
  { match = '(^|\n)[\w-]*> ?$', status = "idle" },
]

[[run_template]]
name = "pytest"
argv = ["pytest", "-q"]
cwd = "{folder}"

[[slash]]
command = "/undo"
description = "Undo the last commit Aider made"

[[slash]]
command = "/tokens"
description = "Show what is in the context window"
```

### The profile

`[[profile]]` is an agent launch profile. Its id is `<add-on id>.<name>`, here
`tutorial-aider.aider`. A session started from it runs `argv[0]` with the rest of `argv` and then
`args`: `aider --no-auto-commits`.

Every argv element is a **plain token**: letters, digits and `_ - . / \ : = + @ ,`. No spaces,
quotes, `$`, `%`, `&`, `|` or `;`, so nothing in a manifest can reach a shell. Split
`--model gpt-4o` into two elements. A token that is not plain skips the profile with a message
that says which element. See [Plain tokens](addons.md#plain-tokens).

`resume` says what happens when the app starts again:

| `resume` | On restore |
|---|---|
| `"re-run"` | The same command is started again. |
| `"none"`, or left out | The session comes back asleep; you wake it. |

A session from a profile whose add-on is not enabled always comes back asleep.

### Status rules

CodeShellManager shows each session's status (working, needs you, idle). For a program it does not
know, the profile's `status` rules decide. About once a second, while the screen changes, the last
12 non-empty lines of the screen (at most 4 KiB) are matched against the rules in order; the first
match sets the status. No match leaves the status as it was decided otherwise.

The statuses are `needs_you_approval`, `needs_you_question`, `working`, `idle` and `done`.

Write the patterns as TOML literal strings (`'...'`), so a backslash is a regex backslash and not
a TOML escape. They are [Rust regex](https://docs.rs/regex/latest/regex/#syntax) syntax.

The 12 lines are matched as **one text**, joined with line breaks. So `^` and `$` are the start of
the first line and the end of the last, not of each line. That is useful: a question that was
answered three lines up should not count, and ending a rule with `[^\n]*$` makes it look only at
the last line. The rules above read:

| Rule | Matches when |
|---|---|
| `\(Y\)es/\(N\)o[^\n]*$` | The last line holds Aider's question, `... (Y)es/(N)o [Yes]:` |
| `Waiting for [^\n]*$` | The last line is Aider's `Waiting for <model>` spinner |
| `(^\|\n)[\w-]*> ?$` | The last line is the prompt, `> ` (or `architect> ` and the like) |

Trailing spaces are trimmed from each line before the rules see it, so the prompt `> ` arrives as
`>`. Never require a space before `$`: write ` ?$` or `\s*$`, as the idle rule does.

Use `(?m)` at the start of a pattern if you want `^` and `$` to match at every line.

**Finding the text to match.** Start the agent in a session, get it to the state you want to
detect, and read the screen as plain text:

```sh
csm --instance ~/csm-addon-test/state.json session-list
csm --instance ~/csm-addon-test/state.json session-read-screen --session-id <id>
```

Copy the wording from there. Agents change their wording between releases, so keep rules short and
check them after an update. These rules match Aider as it reads at the time of writing.

If you write the agent yourself, it can report its status directly instead, with OSC 7501
([shell-integration.md](shell-integration.md)). While a session reports through OSC 7501, the
status rules are not used.

See [Profiles](addons.md#profiles).

### Run template and slash presets

A `[[run_template]]` is a command you can add to a session's **Runs**. Its argv is joined with
spaces (`pytest -q`) and run in a shell, like any run command. `cwd` may only be `{folder}` (the
session's folder) for now. See [Run templates](addons.md#run-templates).

A `[[slash]]` preset is added to the slash menu, unless you already have the same command. Its
description gets the add-on's name: `Undo the last commit Aider made (Aider (tutorial))`. See
[Slash presets](addons.md#slash-presets).

### Enable it and use it

Reload, then **Enable…**. The dialog shows exactly what will run:

```
Launch profiles: tutorial-aider.aider runs `aider --no-auto-commits` (on restore: re-run).
Run commands, run in a shell when started: tutorial-aider.pytest runs `pytest -q`.
Claude slash presets: /undo, /tokens.
Launch Aider with status detection, a pytest run command and two Aider slash commands.
By CodeShellManager tutorial.
Enabling is saved. If the file changes later, it is turned off until you enable it again.
```

Then:

- **New session** (Ctrl+T): the Profile row has an `Add-on: aider` chip. Pick it and a folder.
  Or from the command line: `csm session-new --folder <folder> --profile tutorial-aider.aider`.
  A profile sets the command, so `--command` and `--args` are refused with it.
- **Runs** for that session: a `pytest (add-on)` button adds the run command
  (`addon_run_apply`).
- The slash menu lists `/undo` and `/tokens`.

When Aider asks `(Y)es/(N)o`, the session moves to **Needs you**.

## Step 3: A theme

A pack can carry colour themes. Create `addons/tutorial-theme/addon.toml`:

```toml
[addon]
id = "tutorial-theme"
name = "Harbour theme (tutorial)"
version = "0.1.0"
description = "A dark blue-grey theme with soft corners."
api = 1
kind = "pack"

[[theme]]
id = "harbour"
name = "Harbour"
base = "dark"

[theme.colors]
base = "#1b2430"
mantle = "#161d27"
crust = "#11171f"
text = "#dde6f0"
blue = "#6cb6ff"
# ... the example sets all 26 slots

[theme.terminal]
cursor = "#6cb6ff"

[theme.style]
corners = "soft"
```

- `base` is `dark` or `light`. Every colour you leave out is taken from the base theme (Catppuccin
  Mocha for dark, Latte for light), so you can start with three or four colours and add more.
- `[theme.colors]` takes the 26 Catppuccin slot names (`base`, `mantle`, `crust`, `surface0` to
  `surface2`, `overlay0` to `overlay2`, `subtext0`, `subtext1`, `text`, and the accents `blue`,
  `green`, `red` and so on). The app derives all its colours from them.
- `[theme.terminal]` overrides the terminal's 16 ANSI colours, `foreground`, `background`,
  `cursor` and `selection`. Left out, they follow the palette.
- `[theme.style]` is optional: `corners` (`rounded`, `square`, `soft`), `borders` (`flat`,
  `bevel`), title bar colours and fonts shipped in the add-on's folder.

The full example with all 26 colours is
[tutorial-theme/addon.toml](addons/examples/tutorial-theme/addon.toml).

Enable it, then pick **Harbour** under **Settings > Appearance > Dark theme**. The app's id for it
is `tutorial-theme.harbour`: `csm theme-set --mode dark --dark tutorial-theme.harbour` does the same.

**Live reload.** While the add-on is enabled, save a change to a colour and the window follows
within about a second. Only changes inside `[[theme]]` tables do this; any other change turns the
add-on off until you enable it again.

**Contrast.** Text that is hard to read is reported, not refused: the row lists a problem such as
``Skipped: theme `harbour`: warning: text on base has a contrast of 3.1:1 (at least 4.5:1 reads
well); the theme still loads``. A colour that does not parse, or an unknown key, is listed the same
way and the base theme's colour is used.

See [Themes](addons.md#themes).

## Step 4: Palette commands

A `[[command]]` puts an entry in the command palette (Ctrl+K) that calls one of the app's tools
with fixed parameters. Add one to each pack.

In `tutorial-aider/addon.toml`:

```toml
[[command]]
id = "new"
title = "New Aider session"
tool = "session_new"
params = { profile = "tutorial-aider.aider", name = "Aider" }
```

In `tutorial-theme/addon.toml`:

```toml
[[command]]
id = "use"
title = "Use the Harbour theme"
tool = "theme_set"
params = { mode = "dark", dark = "tutorial-theme.harbour" }
```

Reload and enable both again (they changed). The palette lists them under **Add-on commands**. The
enable dialog shows each with its exact parameters:
`Palette commands: New Aider session (calls session_new with {"name":"Aider","profile":"tutorial-aider.aider"}).`

A click runs the tool as you, with no further question, because you approved the exact call when
you enabled the add-on. That is why the tools a command may name are limited: read-only tools, and
`session_new`, `session_focus`, `session_wake`, `session_recent`, `layout_set`, `theme_set`,
`view_set`, `window_show`, `inspector_show`, `inbox_next`, `pane_focus_next`, `pane_focus_prev`,
`rail_tab_next`, `rail_tab_prev`, `session_focus_next`, `session_focus_prev`, `group_focus_next`,
`group_focus_prev`, `session_back` and `session_forward`. A command that names anything else (a tool that types into a
session, `settings_set`, an `addon_*` tool, a tool that does not exist) is dropped and listed as a
problem, for example ``command `x`: `settings_set` is not one of the tools a palette command may
call (it could change settings or what runs); ignored``.
[tools.md](tools.md) lists every tool and its parameters. See
[Palette commands](addons.md#palette-commands).

**New session forms** are the other way to add something to the app's own dialogs: a tab in the
New session dialog with a picker. They belong to process add-ons, because the picker and the submit
call the add-on's own tools. Read [New session forms](addons.md#new-session-forms) after step 5.

## Step 5: A process add-on

A process add-on is a program. CodeShellManager starts it when you enable the add-on, talks to it
over its stdin and stdout, and offers its tools everywhere a built-in tool appears: the palette,
`csm <tool>`, and MCP for agents.

This one keeps short notes. It is written in plain Node.js (18 or newer) with no packages, so there
is nothing to build. Any language works: the program only reads and writes lines of JSON.

**A process add-on is not sandboxed.** It runs with your full user rights, whatever it declares.
The enable dialog says so first. Enable only programs from a source you trust.

### The manifest

`addons/tutorial-notes/addon.toml`:

```toml
[addon]
id = "tutorial-notes"
name = "Notes (tutorial)"
version = "0.1.0"
description = "Keeps short notes: add them from the palette, the CLI, an agent or its own screen, and grab the last line of a session's screen."
api = 1
kind = "process"

[process]
argv = ["node", "plugin.js"]
effects = ["stores_data", "reads_session_content"]
calls = ["session_read_screen"]
```

- `argv` is the program and its arguments, plain tokens, run without a shell. Its **working folder
  is the add-on folder**, so `plugin.js` is found there. `argv[0]` may be a bare name (looked up
  beside the app, then on PATH, as `node` is here), an absolute path, or a path inside the add-on
  folder such as `./bin/notes.exe`. It may not be `csm` or `codeshell`.
- `effects` is the most the add-on's tools may do. CodeShellManager uses it for consent (below).
- `calls` lists app tools the add-on may run without a consent card each time (below).

A process add-on contributes tools (and screens and New session forms). A `[[profile]]`,
`[[run_template]]`, `[[slash]]`, `[[command]]` or `[[theme]]` in it is ignored and reported; put
those in a pack.

Put [plugin.js](addons/examples/tutorial-notes/plugin.js) beside it. The rest of this step goes
through what it does.

### The messages

The messages are [JSON-RPC 2.0](https://www.jsonrpc.org/specification), one JSON object per line,
each line at most 1 MiB. A request has an `id` and expects an answer with the same `id`; a
notification has none. Both sides send both kinds.

**Everything the program writes to stdout must be such a line.** A line that is not JSON, such as
a stray `console.log("debug")`, stops the add-on. Write debug output to stderr
(`console.error`).

This is a whole session, as the lines go back and forth (`->` is CodeShellManager to the add-on,
`<-` the other way; each message is one line on the wire, wrapped here):

```
-> {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"api":1,"csm_version":"2.0.0",
     "capabilities":{"caller":1,"data_dir":1,"standing_calls":1,"screens":2,"status":1},
     "data_dir":"C:\\Users\\you\\AppData\\Roaming\\CodeShellManager2\\addon-data\\tutorial-notes"}}
<- {"jsonrpc":"2.0","id":1,"result":{"api":1,"name":"Notes (tutorial)","tools":[
     {"id":"tutorial-notes.add","title":"Add a note","summary":"Adds a short note (up to 500 characters).",
      "input_schema":{"type":"object","properties":{"text":{"type":"string","description":"The note"}},
                      "required":["text"],"additionalProperties":false},
      "effects":["stores_data"]},
     {"id":"tutorial-notes.list","title":"List notes","summary":"Lists the notes, oldest first.","effects":[]},
     ...],
     "screens":[...]}}
<- {"jsonrpc":"2.0","method":"csm/status","params":{"text":"No notes","tone":"idle"}}
<- {"jsonrpc":"2.0","method":"csm/log","params":{"message":"ready, 0 note(s), saved in ..."}}

   (you run: csm tutorial-notes.add --text "Check the flaky test")
-> {"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"tutorial-notes.add",
     "arguments":{"text":"Check the flaky test"},"caller":{"kind":"cli"}}}
<- {"jsonrpc":"2.0","method":"csm/status","params":{"text":"1 note","tone":"ok"}}
<- {"jsonrpc":"2.0","id":2,"result":{"message":"Added note 1.","data":{"note":{"id":1,
     "text":"Check the flaky test","by":"cli","time_ms":1765700000000}}}}

   (you pick "Grab a screen line" in the palette, with a session in front of you)
-> {"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"tutorial-notes.grab",
     "arguments":{"session_id":"4f1c..."},"caller":{"kind":"ui"}}}
<- {"jsonrpc":"2.0","id":1,"method":"csm/call","params":{"tool":"session_read_screen",
     "params":{"session_id":"4f1c..."}}}
-> {"jsonrpc":"2.0","id":1,"result":{"message":"24 lines","data":{"session_id":"4f1c...","text":"..."}}}
<- {"jsonrpc":"2.0","id":3,"result":{"message":"Added note 2 from the screen.","data":{...}}}
```

In order:

1. **`initialize`** is the first message. `api` is the protocol version (1). `capabilities` says
   which optional features this CodeShellManager has; ignore names you do not know, and check one
   before you rely on it (the example declares its screen only if `screens` is there).
   `data_dir` is a folder for the add-on's own files, created for it, given only when the manifest
   declares `stores_data` (otherwise `null`: keep data in memory).
2. **The answer** must come within 10 seconds. It gives the add-on's `name` and its `tools`.
   Each tool id is `<add-on id>.<name>`, the name in lowercase letters, digits and `_`.
   `input_schema` describes the arguments: MCP clients see it, and `csm` builds its flags from it
   (and asks for the `required` ones). The app does **not** check a call's arguments against it,
   so an agent can send anything: check them in your code, as `callTool` does.
3. **`tools/call`** runs a tool. `caller` is filled in by CodeShellManager, never by the
   arguments: `kind` is `ui` (you, in the app), `cli` (`csm`), `external` (an MCP client, with its
   `client` name and, inside one of your sessions, `session_id`, `session_name` and `project`),
   `addon` (another add-on) or `peer` (a paired device). The notes record it as `by`. Answer with
   `result: {message, data}` (both optional; `message` is what the palette and `csm` show, at most
   500 characters), or with `error: {code, message}`, which becomes a failed call showing your
   message. A call not answered in 30 seconds fails.
4. **`csm/call`** is the add-on calling one of the app's tools, here `session_read_screen`. It is
   a request from the add-on, with the add-on's own ids. A failure comes back as an `error` whose
   `message` says why.
5. **`csm/status`** sets the one-line state shown on the add-on's row in Settings > Add-ons and as
   a dot in the title bar (`tone`: `ok`, `warn`, `error` or `idle`; `idle` hides the dot).
   **`csm/log`** writes a line to the app log.

See [Messages](addons.md#messages) for every field and limit.

### The code

[plugin.js](addons/examples/tutorial-notes/plugin.js) is about 280 lines. The parts that matter:

```js
function send(message) {
  process.stdout.write(JSON.stringify({ jsonrpc: '2.0', ...message }) + '\n');
}

// Runs a CodeShellManager tool as this add-on. Resolves with its { message, data }.
function csmCall(tool, params) {
  const id = nextRequestId++;
  send({ id, method: 'csm/call', params: { tool, params } });
  return new Promise((resolve, reject) => waiting.set(id, { resolve, reject }));
}
```

Reading is one line at a time. A message with `method` and `id` is a request to answer, one with
`method` only is a notification, and one with neither is the answer to our own `csm/call`:

```js
input.on('line', (line) => {
  let msg;
  try {
    msg = JSON.parse(line);
  } catch {
    return console.error('not JSON from CodeShellManager: ' + line.slice(0, 200));
  }
  if (msg.method !== undefined && msg.id !== undefined) {
    onRequest(msg.id, msg.method, msg.params || {});
  } else if (msg.method !== undefined) {
    onNotification(msg.method, msg.params || {});
  } else if (waiting.has(msg.id)) {
    const { resolve, reject } = waiting.get(msg.id);
    waiting.delete(msg.id);
    if (msg.error) reject(new ToolError(-32000, msg.error.message));
    else resolve(msg.result || {});
  }
});
// When stdin closes, nothing more will come. (To stop us, CodeShellManager ends the process.)
// Nothing else keeps Node running, so the process then ends on its own once its output is written.
```

Tool calls are handled without blocking: `grab` waits for its `csm/call` answer while other
messages keep coming in. A tool that throws answers with an error:

```js
case 'tools/call':
  try {
    reply(id, await callTool(params.name, params.arguments || {}, params.caller));
  } catch (e) {
    replyError(id, e.code || -32000, e.message);
  }
  return;
```

The notes are saved in `<data_dir>/notes.json`, written to a temporary file and renamed, so a crash
never leaves half a file.

### Effects and consent

Enabling is the consent point. The dialog for this add-on starts:

```
This add-on runs a program on this computer with your full user rights. CodeShellManager cannot
limit what it reads, writes or runs. Enable it only if you trust where it came from.
Process add-on. It runs `node plugin.js` as a program, with its working folder set to the add-on
folder. It declares these effects: stores_data, reads_session_content. Its tools appear in the
palette, the CLI and MCP; a tool that uses an effect asks before it runs for MCP clients.
It says it stores its own data in a folder the app gives it (addon-data/<id>).
Standing permission: enabling this add-on lets it run exactly these app tools through the app
without asking each time: session_read_screen (reads session content). Other app tools it calls
through the app ask as usual. If the file changes, this ends until you approve it again.
```

After that, each tool's `effects` decide whether an **MCP client** (an agent) is asked before the
tool runs. You, in the app or with `csm`, are not asked.

| Tool | `effects` | An agent calling it |
|---|---|---|
| `tutorial-notes.add`, `.remove` | `stores_data` | Runs: writing only to its own folder asks no one |
| `tutorial-notes.list` | `[]` | Runs |
| `tutorial-notes.grab` | `reads_session_content`, `stores_data` | Gets a consent card first: it returns what is on a session's screen |

- `writes_filesystem`, `launches_process`, `sends_input` and `reads_session_content` ask;
  `accesses_network`, `stores_data` and `stores_secrets` do not. See
  [Effects and consent](addons.md#effects-and-consent).
- A tool may only name effects the manifest declares. One that names another is refused (the
  other tools still load) and the problem shows in `plugin_status`.
- A tool that leaves `effects` out gets all of the add-on's effects. Say `[]` for a tool that uses
  none.
- Effects are a promise the add-on makes, not a limit the app enforces. Declare them honestly.

**`calls`, the standing permission.** When the add-on itself runs an app tool with `csm/call`, it
is treated like an MCP client: `session_read_screen` reads session content, so each call would put
a consent card in front of you, even when you pressed the button. Listing it in `calls` approves
it once, with the add-on. Only list what the add-on needs. The add-on management tools,
`settings_set`, the run command tools and a few others can never be listed. See
"Standing consent" under [Messages](addons.md#messages).

### Use it

Install the folder (`addon.toml` and `plugin.js`), Reload, Enable. The row reads
`Process: running · pid 1234 · 4 tool(s)` and the status line `No notes`. Then:

- The palette (Ctrl+K) lists **Add a note**, **List notes**, **Remove a note** and **Grab a screen
  line**. The palette fills a required `session_id` with the session in front of you, so **Grab a
  screen line** works from there. It cannot fill `text` or `id`, so **Add a note** only says
  `“Add a note” needs text: use it from its menu.`: add notes from the command line, an agent, or
  the screen in step 6.
- From the command line, tool names keep their dot, and `_` becomes `-` in names and flags. A
  missing required flag is a usage error (`error: tutorial-notes.add needs --text`, exit code 2):

  ```sh
  csm --instance ~/csm-addon-test/state.json tutorial-notes.add --text "Check the flaky test"
  csm --instance ~/csm-addon-test/state.json tutorial-notes.list --json
  csm --instance ~/csm-addon-test/state.json tutorial-notes.grab --session-id <id>
  ```

- An agent connected with `csm mcp` sees the tools after it calls `toolset_enable` with
  `addons`. Each tool's description starts with ``[Add-on `tutorial-notes`; text written by the
  add-on]``, so nobody takes it for the app's own.

### Failures and restarts

- The process is stopped when it exits, writes a line that is not a JSON-RPC message, writes a
  line over 1 MiB, or does not answer `initialize` within 10 seconds. Calls waiting on it fail
  with "the add-on stopped before it answered".
- It is started again after 1, 2, 4, 8 and 16 seconds. After 5 restarts (6 failures in a row) it is left alone
  (`gave up after repeated crashes`) until you press **Restart** in Settings > Add-ons
  (`plugin_restart`). A run that lasted 60 seconds resets the count.
- Disabling the add-on, a reload that finds its `addon.toml` changed, or quitting the app stops
  it. The whole process tree is ended without a message first (on macOS and Linux it gets TERM,
  then KILL 0.4 seconds later), so save as you go, as the example does after every change.
- Its stderr is kept as a 2 KiB tail. `csm plugin-status --json` shows it with the state, the pid,
  the restart count, the last error and any handshake problems.

See [Failures and restarts](addons.md#failures-and-restarts).

### Secrets

The example keeps no secrets. An add-on that needs a token declares `stores_secrets` and keeps it
in the OS keychain through `csm/call`:

```
<- {"jsonrpc":"2.0","id":7,"method":"csm/call","params":{"tool":"addon_secret_set",
     "params":{"key":"api-token","value":"..."}}}
<- {"jsonrpc":"2.0","id":8,"method":"csm/call","params":{"tool":"addon_secret_get",
     "params":{"key":"api-token"}}}
-> {"jsonrpc":"2.0","id":8,"result":{"message":"...","data":{"key":"api-token","value":"..."}}}
```

Only the add-on that stored a secret can read it; you, `csm` and agents cannot. Never put a secret
in `addon.toml`, in a tool's `message` or in a screen. To ask the person for one, use a
`text_input` with `"secret": true` on a screen (step 6). See
[Remotes, session notes, sleep and wake, and secrets](addons.md#remotes-session-notes-sleep-and-wake-and-secrets).

## Step 6: A screen

A process add-on can show its own screens inside the app. It does not draw: it sends a tree of
widgets as JSON, and CodeShellManager checks it and draws it with its own widgets and theme. The
Notes screen has a title, a field to add a note, and the notes with a Remove button each.

### Declare it

In the `initialize` answer, next to `tools`:

```js
const SCREEN = { id: `${ID}.board`, title: 'Notes', icon: 'note', scope: 'global',
                 summary: 'Your notes: add and remove them.' };

reply(id, { api: 1, name: 'Notes (tutorial)', tools: TOOLS, screens: canScreens ? [SCREEN] : [] });
```

- `id` is `<add-on id>.<name>`, like a tool. `title` is required. `icon` names one of the app's
  icons (an unknown one shows none).
- `scope` is `global` (the default), `project` or `session`: what the screen needs to open. A
  project or session screen gets the session's `session_id`, `project` and `folder` in its
  context.
- `canScreens` is `capabilities.screens >= 1` from `initialize`. An add-on may declare up to 4
  screens.

The screen is offered while the process runs: **Open Notes** in the palette, an **Open Notes**
button on the add-on's row in Settings > Add-ons, and `csm screen-open --screen tutorial-notes.board`.

### Answer screen/open

Opening sends a request. Answer within 10 seconds with revision 1 and the tree:

```
-> {"jsonrpc":"2.0","id":9,"method":"screen/open","params":{"screen":"tutorial-notes.board",
     "instance":"i1","context":{"session_id":null,"project":null,"folder":null,"path":null,"args":null},
     "theme":"dark"}}
<- {"jsonrpc":"2.0","id":9,"result":{"rev":1,"root":{"type":"column","gap":"md","children":[...]}}}
```

`theme` is there only when whoever opened the screen passed one; Settings > Add-ons does not.
`instance` names this open screen in every later message. The example remembers each open
instance and the last revision it sent:

```js
case 'screen/open':
  screens.set(params.instance, 1);
  return reply(id, { rev: 1, root: view(false) });
```

### The tree

A node is `{"type": ..., "key"?: ..., ...props}`. In short, `view()` builds:

```js
{
  type: 'column', gap: 'md', children: [
    { type: 'text', text: 'Notes', style: 'title' },
    { type: 'text_input', key: 'new', placeholder: 'Write a note', submit_label: 'Add',
      max_len: 500, reset: resetInput },
    // one row per note:
    { type: 'row', gap: 'sm', align: 'center', children: [
      { type: 'badge', text: n.by, tone: 'info' },
      { type: 'text', text: n.text },
      { type: 'button', label: 'Remove', kind: 'ghost', icon: 'trash',
        action: { tool: 'tutorial-notes.remove', params: { id: n.id } } },
    ] },
    // or, with no notes:
    { type: 'empty', title: 'No notes yet', body: 'Type one above, or run: csm tutorial-notes.add --text "..."', icon: 'note' },
  ],
}
```

(the example wraps the rows in a `scroll`). Every node that sends events needs a `key`, unique in
the tree. Colours, sizes and fonts are never yours to set: `tone`, `style`, `kind` and `gap` pick
from the app's own. An unknown `type` draws as a small "unsupported" box, so a newer add-on still
opens on an older app. See [The widgets](addons.md#the-widgets) for every type, including lists,
file trees, tabs, Markdown, code and diffs.

### Events and buttons

There are two ways for a widget to reach the add-on.

**Events.** The text field sends a `screen/event` notification when you press Enter or **Add**:

```
-> {"jsonrpc":"2.0","method":"screen/event","params":{"instance":"i1","rev":1,"key":"new",
     "kind":"submit","value":{"value":"Check the flaky test"}}}
```

`rev` is the revision you were looking at. A button with `"event": true` (and a `key`) sends
`"kind":"click"` the same way; lists, selects and checkboxes send `select` and `toggle`. See
[Events and buttons](addons.md#events-and-buttons).

**Buttons bound to a tool.** The Remove button has an `action` instead. A click runs
`tutorial-notes.remove` with `{"id": 1}` as your click, through the normal tool dispatch, so the
add-on gets an ordinary `tools/call` with `"caller":{"kind":"ui"}`. A button can run the add-on's
own tools and a few of the app's (`session_focus`, `inspector_show`, its own `screen_open` and
`remote_open`, `session_new_dialog`); `session_send_text`, `open_url` and `open_with` run only after
a confirm the app draws. Anything else draws disabled, with the reason as its tooltip.

### Update the screen

After any change, the add-on sends the whole tree again as a `screen/render` notification, with a
higher `rev`:

```js
function render(instance, resetInput = false) {
  const rev = (screens.get(instance) || 0) + 1;
  screens.set(instance, rev);
  notify('screen/render', { instance, rev, root: view(resetInput) });
}
```

- `changed()` re-renders every open instance, so a note an agent adds with `csm` or MCP appears
  on the screen at once.
- A render whose `rev` is not newer than what is shown is dropped.
- What you type in a `text_input` stays while the screen re-renders. After a submit, the example
  renders that screen once with `reset: true` on the field, which empties it.
- For large screens, `screen/patch` replaces, removes or appends single keyed nodes instead of
  the whole tree.

Handle the notifications the app sends about screens too:

| Notification | Meaning | The example |
|---|---|---|
| `screen/refresh` | Send a full render (a patch did not fit) | `render(instance)` |
| `screen/closed` | The person closed it | forgets the instance |
| `screen/error` | Your tree or patch was refused; the old one stays | logs `message` to stderr |

A tree that breaks a limit (5,000 nodes, depth 32, 768 KiB) or is malformed is refused as a whole.
The screen shows "Notes (tutorial) sent a view CSM could not show: <reason>" and you get
`screen/error`. Nothing crashes. See [Updates](addons.md#updates-render-patch-refresh-error).

The person closes a screen; an add-on cannot close one.

## Step 7: Test, debug and share

### Check the program on its own

A process add-on can be tried without the app: pipe it the messages and read what it writes.
From the add-on folder:

```sh
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"api":1,"capabilities":{"screens":2},"data_dir":null}}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"tutorial-notes.add","arguments":{"text":"hi"},"caller":{"kind":"cli"}}}' \
  '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"tutorial-notes.add","arguments":{},"caller":{"kind":"cli"}}}' \
  | node plugin.js
```

Every line that comes back must be JSON. The third call shows the error answer:
`{"jsonrpc":"2.0","id":3,"error":{"code":-32602,"message":"`text` must be a non-empty string"}}`.

### Logs

The app log is `<config dir>/logs/codeshell.log`. For a process add-on it has:

```
add-on tutorial-notes: started `node` (pid 1234, run 1)
add-on tutorial-notes: running, 4 tool(s), screens [tutorial-notes.board]
add-on tutorial-notes: ready, 0 note(s), saved in ...
```

and a `handshake problem:` line for each tool or screen that was refused. The `ready` line is the
example's own `csm/log`. Set `CSM_LOG=debug` before starting the app for more.

### Where to look when something is wrong

| You see | Look at |
|---|---|
| The add-on is not listed | The folder name and that it holds `addon.toml`; press Reload. A `--clean` run reads no add-ons. |
| `error` on the row | The message: TOML syntax, a missing `[addon]` field, folder name and id differ |
| An entry is missing | `Skipped:` lines on the row, or `problems` in `csm addon-list --json` |
| A setting has no effect | The key's spelling: unknown keys inside most tables are ignored silently |
| `Process: crashed` | `Last error` on the row; `csm plugin-status --json` for the stderr tail |
| A tool is missing | `problems` in `csm plugin-status --json` (a bad id, an undeclared effect) |
| A status rule never fires | Read the screen (`session-read-screen`); remember `^` and `$` are the start and end of all 12 lines |
| The add-on turned itself off | You changed `addon.toml`: enable it again |

### Share it

There is no registry or signing yet. An add-on is its folder:

1. Zip the folder (`addon.toml` and whatever it needs: the program, fonts and their licence).
2. The person unzips it into their add-ons folder, keeping the folder name, presses Reload and
   Enable. The dialog shows them what it adds and runs.
3. A process add-on needs its runtime on their machine (Node.js here), or ship a compiled program
   in the folder and name it as `./bin/<program>`.
4. Raise `version` when you change it. Any change to `addon.toml` asks the person to enable it
   again; a change to `plugin.js` alone does not, so say in your notes what changed.

### Checklist

- The folder name equals `id`; `id` uses only `a-z`, `0-9` and `-`.
- `api = 1`, `version` is a semantic version, `kind` is `pack` or `process`.
- Argv elements are plain tokens: one word each, no quotes or spaces, no `{folder}`.
- Regexes are TOML literal strings (`'...'`); `$` is the end of the screen's last line.
- A pack's palette commands name allowed tools only.
- A process add-on writes nothing but JSON-RPC lines to stdout, answers `initialize` within 10
  seconds and each call within 30.
- Every tool id starts with `<add-on id>.`; tool names use lowercase letters, digits and `_`.
- Tool `effects` are declared honestly and are a subset of `[process] effects`; `[]` for none.
- The program checks its own arguments; `input_schema` is not enforced.
- Data goes in `data_dir`, and the add-on copes with `null`. Secrets go in the keychain.
- Each screen render has a higher `rev`; event nodes have unique `key`s; `reset: true` only after a
  submit.

The limits on sizes and counts are in [Limits](addons.md#limits) (manifest),
[Messages](addons.md#messages) (protocol) and [The widgets](addons.md#the-widgets) (screens).

### For contributors to this repository

The tutorial add-ons are tested: `crates/csm-core/tests/example_pack.rs` parses each manifest and
checks the Aider status rules against sample screens, and `crates/csm-engine/tests/tutorial_addons.rs`
loads and enables them through the engine, starts the profile, runs `plugin.js` with Node (skipped
when `node` is not on PATH), its tools, consent, `csm/call` and its screen. Change the examples and
this guide together.
