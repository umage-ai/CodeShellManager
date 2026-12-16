# Links and ports on SSH sessions

An SSH session runs on another machine. A link in its terminal to `http://localhost:3000`,
`http://127.0.0.1:3000`, `http://[::1]:3000` or `http://<name>.localhost:3000` points at that
machine's own port 3000, not at this computer's. CodeShellManager does not open such a link in
your browser by accident.

## What happens when you Ctrl+click a loopback link

Click a link in an SSH session's terminal (Cmd+click on macOS).

1. CodeShellManager reads the session's ssh configuration (`ssh -G`, with the session's `-F`, `-p`,
   `-i`, `-J`, `-o`, `-l` and destination; no connection is made). Off the UI thread.
2. If that configuration forwards the port (a `LocalForward` to `localhost` or `127.0.0.1` on the
   remote side, as a config does for a remote dev server), the link opens on this computer at
   the forwarded port. Nothing is started.
3. Otherwise nothing opens. A card says **"Port 3000 is on <destination>, not on this computer"**
   with two answers:
   - **Forward and open** starts a forward (below) and opens it.
   - **Copy link** copies the link, for example to open it in a browser on the remote host.

Links to other hosts, links in a local or WSL session, and links from a run command open as before.

## Port forwards

A forward is an `ssh -N -L` process that exists only while the session runs. It listens on
`127.0.0.1` on this computer only. It is stopped when its session closes, sleeps or restarts, and
when CodeShellManager quits. Forwards are never saved: after a restart you start them again.

The local port is the remote port when it is free on this computer; otherwise a free port is picked
and the card or the tool tells you which.

The Session tab of an SSH session has a **Ports** list: each address opens on click, and **Stop**
ends the forward.

Tools (see [tools.md](tools.md)):

| Tool | What it does |
|---|---|
| `session_port_forward` | Starts a forward: `session_id`, `remote_port`, optional `local_port`, `open` |
| `session_port_forwards` | Lists the running forwards (and the ones that failed, with why), optionally for one session |
| `session_port_unforward` | Stops one forward (`local_port`) or all of a session's (`all: true`) |

Starting a forward is a process launch and a network use, so a tool call from an MCP client asks you
first.

## Logging in without a prompt

A forward runs with `BatchMode=yes`: it never asks for a password, a key passphrase or a new host
key. So **port forwards need a login without a prompt: use a key (and ssh-agent for a
passphrase).** Set the session's **Key file** (New session or Edit session, SSH; `ssh.key_file` in
`session_new` / `session_edit`): it is passed as `ssh -i <file>` to the session, to its run
commands and to its forwards. A key with a passphrase works once it is loaded into ssh-agent
(`ssh-add`). A host key must be accepted once (connect from a terminal) before a forward can use it.

When a forward cannot log in, or stops by itself later, CodeShellManager reads ssh's exit code and
its error output and says why: in the error of the call (a toast in the app), in the log, and
under **Ports** on the Session tab until the port is forwarded again or the session restarts.
`session_port_forwards` returns the same in `failures` (`remote_port`, `message`,
`needs_prompt_free_login`).

## Reconnect

An SSH session can connect again by itself when the connection drops (a laptop lid closed, Wi-Fi
changed, the far side restarted). It is off by default; turn it on per session with
`ssh.reconnect: true` in `session_new` / `session_edit` (an add-on's remotes can set it in their
`session` object). It is stored in `state.json` as `SshReconnect` and left out when off, so older
files read as before. Pair it with a remote command that reattaches, such as
`["tmux","new-session","-A","-s","main"]` and `resume: "rerun"`: the program keeps running on the
far side and the new connection picks it up.

- **When.** Exit code **255** counts: that is ssh's own "connection lost or could not connect".
  So does any code a remote command cannot give (outside 0–255): Windows OpenSSH exits **-1**
  (0xFFFFFFFF) on "Connection closed by remote host", and a crashed ssh.exe ends with a Windows
  status code. A code from 0 to 254 is the remote side's own end (the program ended, you typed
  `exit`): that leaves the session exited as before, and so does every session without the flag.
- **Reconnect now while reconnecting.** `session_reconnect` on a session that is reconnecting
  (waiting, or running an attempt that has not stayed up a minute yet) never needs `force`: what
  it is printing is the attempt itself, not work of its own.
- **Reconnecting.** The session keeps its place, its pane and its screen (dimmed), and shows
  "Reconnecting… (attempt 3, next in 8 s)" in the sidebar and on the pane, with **Reconnect now**
  and **Stop retrying**. Over the remote-access wire it shows as starting.
- **Backoff.** Attempts wait 1, 2, 4, 8, 16, 30 and then 60 seconds, and keep going every 60 s.
  An attempt that stays up for a minute counts as connected, and the next drop starts again at 1 s.
  The same command line is run every time, with no shell in between.
- **The screen stays.** The last screen is carried into the new terminal before the new ssh prints
  anything, so the pane never goes blank; tmux then redraws over it.
- **Wake.** A jump of the wall clock against the monotonic clock (checked every 5 seconds in the
  engine's tick, no thread and no OS hook) means the machine slept. Every waiting attempt runs at
  once, and every live session with the flag (not held, not asleep) is reconnected at once, since
  its TCP connection is most likely dead even if ssh has not noticed yet.
- **Stops.** Stop retrying (`session_reconnect_stop`), putting the session to sleep, closing it,
  restarting it and quitting the app end the retries. The add-on that owns the session can pause
  them with `session_annotate` `reconnect: "hold"` (it knows its agent is stopped) and resume them
  with `"go"`; the session then shows "Reconnect on hold". Nothing busy-loops: the waits are checked
  on the engine's 100 ms tick and the UI repaints once a second only while it counts down.

| tool | what | effects |
|---|---|---|
| `session_reconnect` | Connect again now: `session_id`, `force` (needed when the session is live and busy, since its connection is ended) | state, launch, network, may discard data |
| `session_reconnect_all` | Every waiting, not held, reconnecting session now: `{reconnecting:[ids], held:[ids]}` | state, launch, network |
| `session_reconnect_stop` | Stop retrying one session: `{stopped}` | state |

## Limits

- Only SSH sessions have a remote host to forward from. The forward uses the session's ssh
  configuration and key file, so anything ssh cannot do without a prompt (a password, a passphrase
  not in ssh-agent, a host key you have not accepted) fails: the forward is refused and the reason
  is in the error (see above).
- Only `http` and `https` links are rewritten. The forward carries the whole port, so the link's
  path and query are kept, but the card's **Forward and open** opens the forwarded root address.
- The check reads `LocalForward` lines from `ssh -G`. A forward that only exists inside a running
  `ssh` you started by hand is not seen; start it with `session_port_forward` instead.
