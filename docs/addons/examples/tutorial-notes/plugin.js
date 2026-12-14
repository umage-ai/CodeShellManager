// Notes (tutorial): a CodeShellManager process add-on in plain Node.js, with no packages.
// docs/build-an-addon.md walks through it (steps 5 and 6); docs/addons.md is the reference.
//
// CodeShellManager runs `node plugin.js` with this folder as the working folder. It sends
// JSON-RPC 2.0 messages on stdin, one per line, and reads ours from stdout the same way.
// Everything on stdout must be such a message: a stray console.log stops the add-on.
// Write debug output to stderr (console.error); plugin_status shows its last 2 KiB.
'use strict';

const fs = require('fs');
const path = require('path');
const readline = require('readline');

const ID = 'tutorial-notes';
const MAX_NOTES = 200;
const MAX_TEXT = 500;

let notes = []; // { id, text, by, time_ms }
let nextNoteId = 1;
let dataFile = null; // <data_dir>/notes.json, or null: the notes live in memory only
let canScreens = false; // whether this CodeShellManager draws add-on screens
const screens = new Map(); // open screen instance -> the rev we last sent
let nextRequestId = 1; // ids of our own requests (csm/call)
const waiting = new Map(); // request id -> { resolve, reject }

// ---- Sending ----------------------------------------------------------------

function send(message) {
  process.stdout.write(JSON.stringify({ jsonrpc: '2.0', ...message }) + '\n');
}
const reply = (id, result) => send({ id, result });
const replyError = (id, code, message) => send({ id, error: { code, message } });
const notify = (method, params) => send({ method, params });

// Runs a CodeShellManager tool as this add-on. Resolves with its { message, data }.
function csmCall(tool, params) {
  const id = nextRequestId++;
  send({ id, method: 'csm/call', params: { tool, params } });
  return new Promise((resolve, reject) => waiting.set(id, { resolve, reject }));
}

class ToolError extends Error {
  constructor(code, message) {
    super(message);
    this.code = code;
  }
}

// ---- The notes ----------------------------------------------------------------

function load() {
  if (!dataFile) return;
  try {
    const saved = JSON.parse(fs.readFileSync(dataFile, 'utf8'));
    if (Array.isArray(saved.notes)) notes = saved.notes.slice(0, MAX_NOTES);
    nextNoteId = notes.reduce((next, n) => Math.max(next, n.id + 1), 1);
  } catch (e) {
    if (e.code !== 'ENOENT') console.error(`could not read ${dataFile}: ${e.message}`);
  }
}

// A failed write (disk full, folder removed) must not end the process: keep the notes in memory,
// say so in the status line and on stderr (CodeShellManager's log), and try again next time.
let saveError = null;
function save() {
  if (!dataFile) return;
  const tmp = dataFile + '.tmp';
  try {
    fs.writeFileSync(tmp, JSON.stringify({ notes }, null, 2));
    fs.renameSync(tmp, dataFile);
    saveError = null;
  } catch (e) {
    saveError = e.message;
    console.error(`could not save the notes: ${e.message}`);
  }
}

function addNote(text, by) {
  if (typeof text !== 'string' || !text.trim()) throw new ToolError(-32602, '`text` must be a non-empty string');
  if (notes.length >= MAX_NOTES) throw new ToolError(-32000, `there are already ${MAX_NOTES} notes; remove some first`);
  const note = { id: nextNoteId++, text: text.trim().slice(0, MAX_TEXT), by, time_ms: Date.now() };
  notes.push(note);
  return note;
}

// The one-line status CodeShellManager shows for the add-on.
function showStatus() {
  if (saveError) return notify('csm/status', { text: 'Notes not saved', tone: 'error' });
  notify('csm/status', notes.length
    ? { text: `${notes.length} note${notes.length === 1 ? '' : 's'}`, tone: 'ok' }
    : { text: 'No notes', tone: 'idle' });
}

// After every change: save, update the status and redraw every open screen.
function changed() {
  save();
  showStatus();
  for (const instance of screens.keys()) render(instance);
}

// ---- Tools ----------------------------------------------------------------------

const TOOLS = [
  {
    id: `${ID}.add`,
    title: 'Add a note',
    summary: 'Adds a short note (up to 500 characters).',
    input_schema: {
      type: 'object',
      properties: { text: { type: 'string', description: 'The note' } },
      required: ['text'],
      additionalProperties: false,
    },
    effects: ['stores_data'],
  },
  {
    id: `${ID}.list`,
    title: 'List notes',
    summary: 'Lists the notes, oldest first.',
    effects: [],
  },
  {
    id: `${ID}.remove`,
    title: 'Remove a note',
    summary: 'Removes the note with this id.',
    input_schema: {
      type: 'object',
      properties: { id: { type: 'integer', description: 'The note id, from tutorial-notes.list' } },
      required: ['id'],
      additionalProperties: false,
    },
    effects: ['stores_data'],
  },
  {
    id: `${ID}.grab`,
    title: 'Grab a screen line',
    summary: "Adds the last non-empty line of a session's screen as a note.",
    input_schema: {
      type: 'object',
      properties: { session_id: { type: 'string', description: 'The session, from session_list' } },
      required: ['session_id'],
      additionalProperties: false,
    },
    effects: ['reads_session_content', 'stores_data'],
  },
];

// CodeShellManager does not check arguments against input_schema: check them here.
async function callTool(name, args, caller) {
  const by = (caller && caller.kind) || 'unknown';
  switch (name) {
    case `${ID}.add`: {
      const note = addNote(args.text, by);
      changed();
      return { message: `Added note ${note.id}.`, data: { note } };
    }
    case `${ID}.list`:
      return { message: `${notes.length} note(s).`, data: { notes } };
    case `${ID}.remove`: {
      const at = notes.findIndex((n) => n.id === args.id);
      if (at < 0) throw new ToolError(-32602, `no note ${JSON.stringify(args.id)}; tutorial-notes.list shows the ids`);
      notes.splice(at, 1);
      changed();
      return { message: `Removed note ${args.id}.`, data: { id: args.id } };
    }
    case `${ID}.grab`: {
      if (typeof args.session_id !== 'string') throw new ToolError(-32602, '`session_id` must be a string');
      const screen = await csmCall('session_read_screen', { session_id: args.session_id });
      const text = (screen.data && typeof screen.data.text === 'string') ? screen.data.text : '';
      const lines = text.split('\n').filter((l) => l.trim());
      if (!lines.length) throw new ToolError(-32000, 'that session shows nothing yet');
      const note = addNote(lines[lines.length - 1], by);
      changed();
      return { message: `Added note ${note.id} from the screen.`, data: { note } };
    }
    default:
      throw new ToolError(-32601, `no tool ${name}`);
  }
}

// ---- The screen -------------------------------------------------------------------

const SCREEN = { id: `${ID}.board`, title: 'Notes', icon: 'note', scope: 'global', summary: 'Your notes: add and remove them.' };

function view(resetInput) {
  const rows = notes.map((n) => ({
    type: 'row',
    gap: 'sm',
    align: 'center',
    children: [
      { type: 'badge', text: n.by, tone: n.by === 'ui' ? 'muted' : 'info' },
      { type: 'text', text: n.text },
      { type: 'button', label: 'Remove', kind: 'ghost', icon: 'trash', action: { tool: `${ID}.remove`, params: { id: n.id } } },
    ],
  }));
  return {
    type: 'column',
    gap: 'md',
    children: [
      { type: 'text', text: 'Notes', style: 'title' },
      { type: 'text_input', key: 'new', placeholder: 'Write a note', submit_label: 'Add', max_len: MAX_TEXT, reset: resetInput },
      rows.length
        ? { type: 'scroll', child: { type: 'column', gap: 'sm', children: rows } }
        : { type: 'empty', title: 'No notes yet', body: 'Type one above, or run: csm tutorial-notes.add --text "..."', icon: 'note' },
    ],
  };
}

function render(instance, resetInput = false) {
  const rev = (screens.get(instance) || 0) + 1;
  screens.set(instance, rev);
  notify('screen/render', { instance, rev, root: view(resetInput) });
}

function screenEvent(p) {
  if (p.key === 'new' && p.kind === 'submit') {
    const text = p.value && typeof p.value.value === 'string' ? p.value.value : '';
    if (!text.trim()) return;
    try {
      addNote(text, 'ui');
    } catch (e) {
      return console.error(e.message);
    }
    save();
    showStatus();
    // Redraw: this screen with the field emptied (reset), any other as usual.
    for (const instance of screens.keys()) render(instance, instance === p.instance);
  }
}

// ---- Messages from CodeShellManager --------------------------------------------------

async function onRequest(id, method, params) {
  switch (method) {
    case 'initialize': {
      if (params.api !== 1) return replyError(id, -32000, `this add-on speaks protocol 1, not ${params.api}`);
      canScreens = ((params.capabilities || {}).screens || 0) >= 1;
      if (typeof params.data_dir === 'string') {
        dataFile = path.join(params.data_dir, 'notes.json');
        load();
      }
      reply(id, { api: 1, name: 'Notes (tutorial)', tools: TOOLS, screens: canScreens ? [SCREEN] : [] });
      showStatus();
      notify('csm/log', { message: `ready, ${notes.length} note(s), ${dataFile ? 'saved in ' + dataFile : 'kept in memory'}` });
      return;
    }
    case 'tools/call':
      try {
        reply(id, await callTool(params.name, params.arguments || {}, params.caller));
      } catch (e) {
        replyError(id, e.code || -32000, e.message);
      }
      return;
    case 'screen/open':
      screens.set(params.instance, 1);
      return reply(id, { rev: 1, root: view(false) });
    default:
      return replyError(id, -32601, `no method ${method}`);
  }
}

function onNotification(method, params) {
  switch (method) {
    case 'screen/event':
      return screenEvent(params);
    case 'screen/refresh':
      return render(params.instance);
    case 'screen/closed':
      return screens.delete(params.instance);
    case 'screen/error':
      return console.error(`screen ${params.instance}: ${params.message}`);
    default:
      return undefined; // events we did not subscribe to, and anything newer: ignore
  }
}

const input = readline.createInterface({ input: process.stdin });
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
