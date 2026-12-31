// Trusted CommonJS extensions only. This process has the user's permissions.
const Module = require('node:module');
const path = require('node:path');
const {pathToFileURL} = require('node:url');
const {AsyncLocalStorage} = require('node:async_hooks');
const send = process.stdout.write.bind(process.stdout);
process.stdout.write = process.stderr.write.bind(process.stderr);
const commands = new Map(), subscriptions = [];
// A callback can outlive its command. Keep each snapshot and edit state separate.
const calls = new AsyncLocalStorage();
let extension, titles, previous;

class Position {
  constructor(line, character) {
    if (!Number.isSafeInteger(line) || !Number.isSafeInteger(character) || line < 0 || character < 0)
      throw RangeError('Invalid position');
    Object.assign(this, {line, character});
  }
  isBefore(p) { return this.line < p.line || (this.line === p.line && this.character < p.character); }
  isEqual(p) { return this.line === p.line && this.character === p.character; }
  isBeforeOrEqual(p) { return this.isBefore(p) || this.isEqual(p); }
  isAfter(p) { return !this.isBeforeOrEqual(p); }
  isAfterOrEqual(p) { return !this.isBefore(p); }
  compareTo(p) { return this.isEqual(p) ? 0 : this.isBefore(p) ? -1 : 1; }
  with(line = this.line, character = this.character) {
    if (typeof line === 'object') ({line = this.line, character = this.character} = line);
    return this.line === line && this.character === character ? this : new Position(line, character);
  }
  translate(line = 0, character = 0) {
    if (typeof line === 'object') ({lineDelta:line = 0, characterDelta:character = 0} = line);
    if (!Number.isSafeInteger(line) || !Number.isSafeInteger(character)) throw TypeError('Invalid position delta');
    return this.with(this.line + line, this.character + character);
  }
}
function asPosition(value) {
  return value instanceof Position ? value : new Position(value?.line, value?.character);
}
class Range {
  constructor(a, b, c, d) {
    const start = typeof a === 'number' ? new Position(a, b) : asPosition(a);
    const end = typeof a === 'number' ? new Position(c, d) : asPosition(b);
    const reverse = end.isBefore(start);
    this.start = reverse ? end : start;
    this.end = reverse ? start : end;
  }
  get isEmpty() { return this.start.isEqual(this.end); }
  get isSingleLine() { return this.start.line === this.end.line; }
  isEqual(range) { return this.start.isEqual(range.start) && this.end.isEqual(range.end); }
  contains(value) {
    const inside = p => Number.isSafeInteger(p?.line) && Number.isSafeInteger(p?.character)
      && this.start.isBeforeOrEqual(p) && this.end.isAfterOrEqual(p);
    return value?.start ? inside(value.start) && inside(value.end) : inside(value);
  }
  with(start = this.start, end = this.end) {
    if (start.line === undefined) ({start = this.start, end = this.end} = start);
    return this.start.isEqual(start) && this.end.isEqual(end) ? this : new Range(start, end);
  }
  intersection(range) {
    const start = this.start.isAfter(range.start) ? this.start : range.start;
    const end = this.end.isBefore(range.end) ? this.end : range.end;
    return end.isBefore(start) ? undefined : new Range(start, end);
  }
  union(range) {
    if (this.contains(range)) return this;
    if (range.contains(this)) return range;
    return this.start.isBefore(range.start) ? new Range(this.start, range.end) : new Range(range.start, this.end);
  }
}
class Selection extends Range {
  constructor(a, b, c, d) {
    const anchor = typeof a === 'number' ? new Position(a, b) : asPosition(a);
    const active = typeof a === 'number' ? new Position(c, d) : asPosition(b);
    super(anchor, active);
    Object.assign(this, {anchor, active});
  }
  get isReversed() { return this.active.isBefore(this.anchor); }
}
class Disposable {
  constructor(release) { this.release = release; }
  dispose() {
    const release = this.release;
    this.release = undefined;
    release?.();
  }
}
const Uri = {
  file:fsPath => ({fsPath, scheme:'file', path:fsPath, toString:() => pathToFileURL(fsPath).href}),
  joinPath:(base,...parts) => Uri.file(path.join(base.fsPath, ...parts))
};
const EndOfLine = {LF:1, CRLF:2};
// Unicode-mode regexes match unpaired surrogates only. Rust strings require
// valid UTF-8. Clean display text, but reject any edit that would lose data.
const display = text => String(text).replace(/[\ud800-\udfff]/gu, '\ufffd');
async function notify(text) {
  const messages = calls.getStore()?.messages;
  if (messages && messages.length < 8) messages.push(display(String(text).slice(0, 4096)));
}
function showMessage(severity) {
  return async (text, ...items) => {
    const picker = calls.getStore()?.picker;
    // Activation, listeners and providers never acquire a choice channel.
    if (!picker || !items.length) return notify(text);
    return picker.message(severity, text, items);
  };
}
function channel() {
  const listeners = new Set();
  const report = error => notify('Extension listener failed: ' + error);
  return {
    clear() { listeners.clear(); },
    subscribe(fn, receiver, disposables) {
      const bound = fn.bind(receiver);
      const item = new Disposable(() => listeners.delete(bound));
      disposables?.push(item);
      listeners.add(bound);
      return item;
    },
    fire(event) {
      for (const listener of [...listeners]) {
        if (!listeners.has(listener)) continue;
        try { Promise.resolve(listener(event)).catch(report); }
        catch (error) { report(error); }
      }
    }
  };
}
const active = channel(), changed = channel();

// Keep even retained sections (e.g. config.get('minimap')) bound to this
// invocation. Listeners fire before installation and use a separate store.
function commandSettings(editor, file) {
  const config = {file};
  const section = source => {
    const result = Object.create(null);
    for (const [name, raw] of Object.entries(source)) {
      const value = typeof raw === 'object' ? section(raw) : raw;
      Object.defineProperty(result, name, {
        enumerable:true,
        get:() => calls.getStore()?.configuration === config ? value : undefined
      });
    }
    return Object.freeze(result);
  };
  config.root = section({editor});
  return config;
}

function getConfiguration(section = '', scope) {
  const config = calls.getStore()?.configuration;
  const matches = config && (scope === undefined ||
    (config.file && scope?.scheme === 'file' && scope.fsPath === config.file &&
      scope.path === config.file && !scope.authority && !scope.query && !scope.fragment));
  const lookup = (object, key) => {
    if (typeof key !== 'string' || !key || key.length > 128) return;
    for (const part of key.split('.')) {
      // Only the null-prototype sections above can be traversed. Never index
      // strings, follow a prototype or treat a missing scope as the active one.
      if (!object || typeof object !== 'object' || !Object.hasOwn(object, part)) return;
      object = object[part];
    }
    return object;
  };
  const root = matches ? config.root : undefined;
  const branch = section === '' ? root : lookup(root, section);
  const view = Object.create(null);
  if (branch && typeof branch === 'object')
    Object.defineProperties(view, Object.getOwnPropertyDescriptors(branch));
  // No update, inspect or change events: there is no settings store here.
  return Object.freeze(Object.assign(view, {
    has:key => lookup(branch, key) !== undefined,
    get:(key, fallback) => lookup(branch, key) ?? fallback
  }));
}

// Keep object identity (including private fields) in this command. Only
// bounded presentation strings cross the pipe, never the filter text.
function commandPicker(seq) {
  let number = 0, pending, closed = false, cancelled = false;
  const field = (value, limit) => {
    if (typeof value !== 'string' || Buffer.byteLength(value) > limit)
      throw Error('Invalid or oversized extension dialog field');
    return display(value);
  };
  const plain = value => typeof value === 'string' && value.length <= 512 &&
    [...value].length <= 256 &&
    !/[\x00-\x1f\x7f-\x9f\u00ad\u061c\u200b\u200e\u200f\u2028-\u202e\u2060\u2066-\u2069\ud800-\udfff\ufeff]/u.test(value);
  function ask(pick, count, navigation = false) {
    const line = JSON.stringify(navigation ? {seq, show:pick} : {seq, pick}) + '\n';
    if (Buffer.byteLength(line) > 65536) throw Error('Extension dialog exceeds 64 KiB');
    if (pending || closed || pick.id !== number + 1 || number >= 4)
      throw Error('Stale or excessive extension dialog');
    number++;
    let resolve;
    const done = new Promise(finish => { resolve = finish; });
    pending = {resolve, done, count, many:pick.many === true, navigation,
      snippet:navigation && pick.snippet !== undefined};
    send(line);
    return done;
  }
  return {
    get cancelled() { return cancelled; },
    async insert(request) {
      if (closed) return false;
      return ask({...request, id:number + 1}, 0, true);
    },
    async reveal(request) {
      if (!await ask({...request, id:number + 1}, 0, true)) {
        calls.getStore().canEdit = false;
        throw Error('The active editor changed or is no longer available');
      }
    },
    async show(items, options = {}, token) {
      if (closed) return;
      if (pending) throw Error('Another Quick Pick is already open');
      const count = Array.isArray(items) ? items.length : -1;
      const many = options?.canPickMany;
      if (token || (many !== undefined && typeof many !== 'boolean') || options?.onDidSelectItem ||
          count < 0 || count > 128 || number >= 4)
        throw Error('Quick Pick supports up to 128 items, boolean canPickMany and no callbacks or tokens (4 dialogs per command)');
      if (!count) return;
      const original = [], rows = [], strings = typeof items[0] === 'string';
      const present = item => {
        if (strings !== (typeof item === 'string') || (!strings &&
            (!item || typeof item !== 'object' || Array.isArray(item) || item.kind === -1)))
          throw Error('Invalid Quick Pick item');
        const label = field(strings ? item : item.label, 256);
        if (!label.trim()) throw Error('Empty Quick Pick label');
        const row = {label, description:field(strings ? '' : item.description ?? '', 512),
          detail:field(strings ? '' : item.detail ?? '', 512)};
        if (many && !strings) {
          const picked = item.picked;
          if (picked !== undefined && typeof picked !== 'boolean') throw Error('Expected boolean picked');
          if (picked) row.picked = true;
        }
        return row;
      };
      for (let i = 0; i < count; ++i) {
        const item = items[i];
        original.push(item);
        rows.push(present(item));
      }
      const pick = {id:number + 1, items:rows, title:field(options?.title ?? '', 256),
        placeholder:field(options?.placeHolder ?? '', 256),
        descriptions:!!options?.matchOnDescription, details:!!options?.matchOnDetail};
      if (many) pick.many = true;
      const result = await ask(pick, original.length);
      if (result == null) return;
      if (!many) return original[result];
      return result.map(i => {
        const current = present(original[i]), shown = rows[i];
        if (current.label !== shown.label || current.description !== shown.description ||
            current.detail !== shown.detail || current.picked !== shown.picked)
          throw Error('Quick Pick item changed');
        return original[i];
      });
    },
    async message(severity, text, items) {
      if (closed) return;
      if (pending) throw Error('Another extension dialog is already open');
      if (items.length > 8) throw Error('At most 8 message actions');
      const message = field(text, 4096);
      if (!message.trim()) throw Error('Expected a nonempty message');
      // Only the two overloads without MessageOptions. Keep the original
      // objects here, including private fields and non-serializable values.
      const strings = typeof items[0] === 'string';
      const title = item => {
        if (!strings && (!item || typeof item !== 'object' || Array.isArray(item) ||
            (item.isCloseAffordance !== undefined && item.isCloseAffordance !== false)))
          throw Error('Expected MessageItem objects without a close affordance');
        const label = strings ? item : item.title;
        if (!plain(label) || !label.trim() || Buffer.byteLength(label) > 128 ||
            /[\u200c\u200d]/u.test(label))
          throw Error('Expected plain message actions without MessageOptions');
        return label;
      };
      const buttons = items.map(title);
      if (new Set(buttons.map(s => s.trim().normalize('NFC'))).size !== buttons.length)
        throw Error('Duplicate message actions');
      const index = await ask({id:number + 1, severity, message, buttons}, buttons.length);
      if (index == null) return;
      if (title(items[index]) !== buttons[index]) throw Error('Message action changed');
      return items[index];
    },
    async input(options = {}, token) {
      if (closed) return;
      if (pending) throw Error('Another extension dialog is already open');
      if (number >= 4) throw Error('Limit of 4 dialogs per command');
      if (token || !options || typeof options !== 'object' || Array.isArray(options) ||
          options.password || options.validateInput !== undefined ||
          Object.keys(options).some(key => !['title','prompt','placeHolder','value','password'].includes(key)))
        throw Error('Only plain, single-line input is supported. No passwords, callbacks or tokens.');
      const value = options.value ?? '';
      if (!plain(value)) throw Error('Expected up to 256 plain characters on one line');
      const pick = {id:number + 1, title:field(options.title ?? '', 256),
        prompt:field(options.prompt ?? '', 512), placeholder:field(options.placeHolder ?? '', 256), value};
      return (await ask(pick, 0)) ?? undefined;
    },
    answer(reply) {
      if (!pending || reply?.seq !== seq || reply.pick !== number) return;
      if (pending.navigation) {
        const answer = pending.snippet ? (reply.inserted ?? reply.shown) : reply.shown;
        if (pending.snippet ? answer !== false && !answer?.selection : typeof answer !== 'boolean') return;
        if (pending.snippet || !answer) closed = true;
        if (!answer) cancelled = true;
        const {resolve} = pending;
        pending = undefined;
        resolve(answer);
        return;
      }
      const result = pending.many ? reply.indices : pending.count ? reply.index : reply.value;
      if (result === null) { closed = true; cancelled = true; }
      else if (pending.many) {
        // A confirmed empty selection is distinct from cancellation. Never
        // accept repeated, reordered or out-of-range indices.
        if (!Array.isArray(result) || result.length > pending.count ||
            result.some((index, i) => !Number.isInteger(index) || index < 0 ||
              index >= pending.count || (i > 0 && result[i - 1] >= index))) return;
      } else if (pending.count ? !Number.isInteger(result) || result < 0 || result >= pending.count
                               : !plain(result)) return;
      const {resolve} = pending;
      pending = undefined;
      resolve(result);
    },
    async close() {
      closed = true;
      await pending?.done;
    }
  };
}
const outputs = outputChannels(calls, display);
const api = {
  Position, Range, Selection, Uri, EndOfLine, Disposable, SnippetString,
  window: {
    createOutputChannel:outputs.create,
    get activeTextEditor() { return calls.getStore()?.editor; },
    showTextDocument,
    onDidChangeActiveTextEditor:active.subscribe,
    async showQuickPick(items, options, token) {
      return calls.getStore()?.picker?.show(items, options, token);
    },
    async showInputBox(options, token) {
      return calls.getStore()?.picker?.input(options, token);
    },
    showInformationMessage:showMessage('information'),
    showWarningMessage:showMessage('warning'),
    showErrorMessage:showMessage('error')
  },
  workspace: {
    getConfiguration,
    get workspaceFolders() { return calls.getStore()?.folders; },
    onDidChangeTextDocument:changed.subscribe,
    getWorkspaceFolder(uri) {
      if (uri?.scheme !== 'file' || !path.isAbsolute(uri.fsPath)) return;
      let best;
      for (const folder of api.workspace.workspaceFolders || []) {
        const rel = path.relative(folder.uri.fsPath, uri.fsPath);
        if (rel === '..' || rel.startsWith('..' + path.sep) || path.isAbsolute(rel)) continue;
        if (!best || folder.uri.fsPath.length > best.uri.fsPath.length) best = folder;
      }
      return best;
    }
  },
  commands: {
    registerCommand(id, fn, receiver) {
      if (typeof id !== 'string' || display(id) !== id || typeof fn !== 'function' || commands.has(id)) throw Error('Invalid or duplicate command');
      const bound = fn.bind(receiver);
      commands.set(id, bound);
      return new Disposable(() => { if (commands.get(id) === bound) commands.delete(id); });
    },
    registerTextEditorCommand(id, fn, receiver) {
      if (typeof fn !== 'function') throw Error('Invalid editor command');
      return api.commands.registerCommand(id, async (...args) => {
        const editor = api.window.activeTextEditor;
        if (editor) await editor.edit(edit => fn.call(receiver, editor, edit, ...args));
      });
    },
    async executeCommand(id, ...args) {
      if (!commands.has(id)) throw Error('Unknown extension command ' + id);
      return commands.get(id)(...args);
    },
    async getCommands() { return [...commands.keys()]; }
  }
};
const testing = installTesting(api);
const trees = installTrees(api);
const load = Module._load;
Module._load = function(id, ...args) { return id === 'vscode' ? api : load.call(this, id, ...args); };

function wordPattern(regex) {
  // Generic VS Code separators: whitespace and ASCII punctuation except
  // underscore. Decimal numbers can also include a minus and a suffix.
  if (regex === undefined) return /-?\d*\.\d\w*|[^\s!-/:-@\[-^\x60{-~]+/gu;
  if (!(regex instanceof RegExp)) throw TypeError('Expected a word RegExp');
  const {source, flags} = regex;
  // One fixed sequence of literals or character classes with at most
  // one trailing repetition. No groups, assertions or backreferences.
  const simple = /^(?:\[(?:\\.|[^\]\\])*\]|\\(?:[pP]\{\w+(?:=\w+)?\}|[dDsSwW]|[^\w])|[^\[\]\\()|+*?{}^$])+[+*]?$/u;
  if (source.length > 256 || !simple.test(source) || /[vy]/.test(flags))
    throw Error('Unsupported word RegExp: use literals or character classes and one optional trailing + or *');
  const pattern = new RegExp(source, flags.includes('g') ? flags : flags + 'g');
  if (pattern.test('')) throw Error('Word RegExp must not match an empty string');
  return pattern;
}

// Identity is scoped to the current command. No path, URL, or editor ID
// supplied by the extension is ever used to find an editor.
const showTargets = new WeakMap();
function currentDocument(editor, {document, uri, path, version}) {
  return editor.document === document && document.uri === uri &&
    document.fileName === path && document.version === version &&
    uri.scheme === 'file' && uri.fsPath === path && uri.path === path &&
    !uri.authority && !uri.query && !uri.fragment;
}
async function showTextDocument(target, options, preserveFocus) {
  const call = calls.getStore(), editor = call?.editor, bound = showTargets.get(editor);
  if (!call?.canEdit || !call.picker || !call.configuration || !bound)
    throw Error('showTextDocument requires a local file in an active command');
  const {document, uri, version, dirty, offset, exact} = bound;
  if ((target !== document && target !== uri) || !currentDocument(editor, bound))
    throw Error('Expected the current document or its original URI');
  if (options !== undefined) {
    if (!options || typeof options !== 'object' ||
        ![Object.prototype, null].includes(Object.getPrototypeOf(options)) ||
        Reflect.ownKeys(options).some(k => k !== 'selection' && k !== 'preserveFocus') ||
        preserveFocus !== undefined)
      throw Error('Only selection and preserveFocus are supported');
    preserveFocus = options.preserveFocus;
  }
  if (preserveFocus !== undefined && typeof preserveFocus !== 'boolean')
    throw TypeError('Expected boolean preserveFocus');
  let selection, next;
  const range = options?.selection;
  if (range !== undefined) {
    if (!(range instanceof Range)) throw TypeError('Expected a Range');
    const start = offset(range.start), end = offset(range.end);
    if (start > end) throw RangeError('Invalid range');
    selection = [start, end];
    next = new Selection(exact(start), exact(end));
  }
  if (call.edited !== undefined || call.showing || call.editing)
    throw Error('Cannot show a document during or after an edit or another navigation');
  call.showing = true;
  try {
    await call.picker.reveal({version, dirty, selection, preserveFocus:preserveFocus ?? false});
    if (next) {
      editor.selections = [next];
      editor.selection = next;
    }
    return editor;
  } finally { call.showing = false; }
}

function snapshot(doc) {
  if (!doc) return;
  const maxBytes = 2 * 1024 * 1024;
  // Match normalize_line_endings in vsr-editor without materializing a
  // second document. Only changed ranges get normalized on command edits.
  function normalizedBytes(value) {
    let bytes = Buffer.byteLength(value);
    const crlf = doc.eol === '\r\n';
    for (let i = 0; i < value.length; ++i) {
      if (value[i] === '\r' && value[i + 1] === '\n') {
        if (!crlf) --bytes;
        ++i;
      } else if (crlf && (value[i] === '\r' || value[i] === '\n')) ++bytes;
    }
    return bytes;
  }
  // JS indices count UTF-16 code units. Ranges exclude the complete CRLF.
  const text = doc.text, starts = [0];
  for (let i = 0; i < text.length; ++i) {
    if (text[i] === '\n' || (text[i] === '\r' && text[i + 1] !== '\n')) starts.push(i + 1);
  }
  function lineEnd(line) {
    if (line + 1 === starts.length) return text.length;
    const end = starts[line + 1] - 1;
    return text[end] === '\n' && text[end - 1] === '\r' ? end - 1 : end;
  }
  function validatePosition(p) {
    if (!Number.isSafeInteger(p?.line) || !Number.isSafeInteger(p?.character))
      throw TypeError('Invalid position');
    if (p.line < 0) return new Position(0, 0);
    const line = Math.min(p.line, starts.length - 1);
    const length = lineEnd(line) - starts[line];
    const character = line === p.line ? Math.max(0, Math.min(p.character, length)) : length;
    return p instanceof Position && character === p.character && line === p.line ? p : new Position(line, character);
  }
  function validateRange(range) {
    const start = validatePosition(range?.start), end = validatePosition(range?.end);
    return range instanceof Range && start === range.start && end === range.end ? range : new Range(start, end);
  }
  function offsetAt(position) {
    const p = validatePosition(position);
    return starts[p.line] + p.character;
  }
  // Keep the existing stricter validation for edits. An invalid target
  // line must never silently become an insertion at the end of the file.
  function editOffset(p) {
    if (!Number.isInteger(p.line) || !Number.isInteger(p.character) || p.line < 0 || p.line >= starts.length || p.character < 0) throw Error('Invalid position');
    return Math.min(starts[p.line] + p.character, lineEnd(p.line));
  }
  function positionAt(n) {
    n = Math.max(0, Math.min(text.length, Math.floor(n)));
    let low = 0, high = starts.length;
    while (high - low > 1) {
      const mid = (low + high) >>> 1;
      if (starts[mid] <= n) low = mid;
      else high = mid;
    }
    return new Position(low, Math.min(n, lineEnd(low)) - starts[low]);
  }
  function lineAt(value) {
    const line = typeof value === 'number' ? value : value.line;
    if (!Number.isInteger(line) || line < 0 || line >= starts.length) throw RangeError('Invalid line');
    const content = text.slice(starts[line], lineEnd(line));
    const first = content.search(/\S|$/);
    const range = new Range(line, 0, line, content.length);
    return {
      lineNumber:line, text:content, range, firstNonWhitespaceCharacterIndex:first,
      isEmptyOrWhitespace:first === content.length,
      rangeIncludingLineBreak:line + 1 < starts.length ? new Range(line, 0, line + 1, 0) : range
    };
  }
  function getWordRangeAtPosition(position, regex) {
    const {line, character} = validatePosition(position);
    const pattern = wordPattern(regex);
    const end = lineEnd(line);
    // Never return a truncated match from a partial slice of a long line.
    if (end - starts[line] > 8192) return undefined;
    const content = text.slice(starts[line], end);
    for (let match; (match = pattern.exec(content));) {
      if (!match[0].length) throw Error('Word RegExp must not match an empty string');
      if (match.index > character) break;
      if (pattern.lastIndex < character) continue;
      // Even a non-Unicode pattern must not produce half a surrogate pair.
      if (/[\udc00-\udfff]/.test(content[match.index]) || /[\udc00-\udfff]/.test(content[pattern.lastIndex]))
        return undefined;
      return new Range(line, match.index, line, pattern.lastIndex);
    }
    return undefined;
  }
  // Rust cursor indices count Unicode scalar values, including both CR and LF.
  function cursor(chars) {
    let i = 0;
    while (chars-- > 0 && i < text.length) i += text.codePointAt(i) > 65535 ? 2 : 1;
    return positionAt(i);
  }
  // Command snapshots carry UTF-16 offsets. Never round a split surrogate
  // or a position inside CRLF to a neighbouring character.
  function exact(offset) {
    if (!Number.isSafeInteger(offset) || offset < 0 || offset > text.length ||
        /[\udc00-\udfff]/.test(text[offset]) || (text[offset] === '\n' && text[offset - 1] === '\r'))
      throw Error('Invalid UTF-16 boundary');
    return positionAt(offset);
  }
  const command = doc.selections !== undefined;
  if (command && (!Array.isArray(doc.selections) || !doc.selections.length || doc.selections.length > 512))
    throw Error('Expected 1 to 512 editor selections');
  const selections = command ? doc.selections.map(pair => {
    if (!Array.isArray(pair) || pair.length !== 2) throw Error('Invalid editor selection');
    return new Selection(exact(pair[0]), exact(pair[1]));
  }) : [new Selection(cursor(doc.anchor), cursor(doc.head))];
  const document = {
    fileName:doc.path || '', uri:doc.path ? Uri.file(doc.path) : undefined, isUntitled:!doc.path,
    languageId:doc.language, version:doc.version, isDirty:!!doc.dirty,
    eol:doc.eol === '\r\n' ? EndOfLine.CRLF : EndOfLine.LF,
    lineCount:starts.length, lineAt, offsetAt, positionAt, validatePosition, validateRange, getWordRangeAtPosition,
    getText(range) {
      if (!range) return text;
      const {start, end} = validateRange(range);
      return text.slice(offsetAt(start), offsetAt(end));
    }
  };
  const editor = {
    selection:selections[0], selections, document, insertSnippet,
    async edit(fn) {
      const call = calls.getStore();
      if (!call?.canEdit || call.editor !== this || call.showing) return false;
      if (call.edited !== undefined) throw Error('Only one edit transaction per command is supported');
      const edits = [];
      let open = true, result, bytes = 0, invalid;
      const replace = (target, value) => {
        if (!open) throw Error('Edit builder expired');
        try {
          const range = target.start ? target : new Range(target, target);
          const a = editOffset(range.start), b = editOffset(range.end), s = String(value);
          bytes += Buffer.byteLength(s);
          if (bytes > maxBytes) throw Error('Extension edit exceeds 2 MiB');
          if (command) {
            if (edits.length >= 512) throw Error('Extension edit exceeds 512 changes');
            if (/[\ud800-\udfff]/u.test(s)) throw Error('Edit produces invalid UTF-16');
            exact(a);
            exact(b);
          }
          edits.push([a, b, s]);
        } catch (error) {
          invalid = error;
          throw error;
        }
      };
      call.editing = (call.editing || 0) + 1;
      try {
        try { result = fn({replace, delete:r => replace(r, ''), insert:(p,s) => replace({start:p,end:p}, s)}); }
        finally { open = false; }
        if (result?.then) await result;
      } finally { --call.editing; }
      if (invalid) throw invalid;
      if (!edits.length) return true;
      if (call.edited !== undefined) throw Error('Only one edit transaction per command is supported');
      const parts = [];
      let end = 0, resultBytes = Buffer.byteLength(text);
      for (const [a, b, s] of edits.sort((x,y) => x[0] - y[0] || x[1] - y[1])) {
        if (a < end || a > b) throw Error('Overlapping edits');
        if (command) {
          const old = text.slice(a, b);
          if (old !== s) resultBytes += normalizedBytes(s) - Buffer.byteLength(old);
        } else parts.push(text.slice(end, a), s);
        end = b;
      }
      if (command) {
        if (resultBytes > maxBytes) throw Error('Extension result exceeds 2 MiB');
        call.edited = edits;
        return true;
      }
      parts.push(text.slice(end));
      const updated = parts.join('');
      if (/[\ud800-\udfff]/u.test(updated)) throw Error('Edit produces invalid UTF-16');
      if (Buffer.byteLength(updated) > maxBytes || (updated !== text && normalizedBytes(updated) > maxBytes))
        throw Error('Extension result exceeds 2 MiB');
      call.edited = updated;
      return true;
    }
  };
  if (command && doc.path) {
    showTargets.set(editor, {
      document, uri:document.uri, path:doc.path, version:doc.version, dirty:document.isDirty, exact,
      applied({start, end, text:inserted, selection, version, dirty}) {
        const next = snapshot({...doc, version, dirty, selections:[selection],
          text:text.slice(0, start) + inserted + text.slice(end)});
        Object.assign(document, next.document, {uri:document.uri});
        editor.selection = next.selection;
        editor.selections = next.selections;
        showTargets.delete(editor);
      },
      offset({line, character}) {
        if (!Number.isSafeInteger(line) || !Number.isSafeInteger(character) ||
            line < 0 || line >= starts.length || character < 0 || character > lineEnd(line) - starts[line])
          throw RangeError('Selection outside the document');
        return starts[line] + character;
      }
    });
  }
  return editor;
}

// No background document stream. Report at most one complete change between
// consecutive command snapshots, and never diff two different editors.
function observe(doc, call) {
  const old = previous;
  previous = doc && {...doc, end:call.editor.document.positionAt(doc.text.length)};
  if (!extension) return;
  if (!!doc !== !!old || doc?.id !== old?.id || doc?.path !== old?.path) {
    active.fire(call.editor);
  } else if (doc && (doc.version !== old.version || doc.text !== old.text || doc.dirty !== old.dirty)) {
    const contentChanges = doc.text === old.text ? [] : [{
      range:new Range(new Position(0, 0), old.end), rangeOffset:0,
      rangeLength:old.text.length, text:doc.text
    }];
    changed.fire({document:call.editor.document, contentChanges});
  }
}
// Recheck the approved marker before loading any extension code. This also
// catches hard links on Windows without opening or reading the file.
function verifyWorkspaceMarker(request) {
  const marker = request.workspaceMarker;
  if (!marker) return;
  const fs = require('node:fs');
  if (!request.activateOnly || extension || request.doc || request.command ||
      request.folders?.length !== 1 || request.root !== request.folders[0][0])
    throw Error('Expected only the reviewed workspace folder.');
  const parts = marker.file.split('/');
  // Use the digests of the managed package from the actual review. Read
  // only the two extension files, never the marker or active editor.
  const hash = require('node:crypto').createHash;
  const chunk = Buffer.alloc(65536);
  for (const [index, source] of [request.manifest, request.entry].entries()) {
    const changed = () => { throw Error('Extension changed after review. Check again.'); };
    const limit = index ? 32 * 1024 * 1024 : 1024 * 1024;
    const stat = fs.lstatSync(source);
    if (!stat.isFile() || stat.nlink !== 1 || stat.size > limit || fs.realpathSync.native(source) !== source)
      changed();
    const digest = hash('sha256');
    const fd = fs.openSync(source, fs.constants.O_RDONLY | fs.constants.O_NOFOLLOW | fs.constants.O_NONBLOCK);
    try {
      for (let size = 0;;) {
        const n = fs.readSync(fd, chunk, 0, chunk.length, null);
        if (!n) break;
        size += n;
        if (size > limit) changed();
        digest.update(chunk.subarray(0, n));
      }
    } finally { fs.closeSync(fd); }
    if (!digest.digest().equals(Buffer.from(marker.package[index]))) changed();
  }
  const changed = () => { throw Error('Workspace file changed or linked. Check again.'); };
  if (!Array.isArray(marker.identities) || marker.identities.length !== parts.length + 1) changed();
  let file = request.root;
  const inspect = index => {
    const stat = fs.lstatSync(file, {bigint:true});
    const id = process.platform === 'win32' ? [stat.ino, stat.birthtimeNs] :
      index === parts.length ? [stat.dev, stat.ino, stat.ctimeNs] : [stat.dev, stat.ino];
    if (id.join('/') !== marker.identities[index]) changed();
    return stat;
  };
  for (const [index, part] of parts.entries()) {
    if (!part || part === '.' || part === '..' || /[\\:]/.test(part) || !inspect(index).isDirectory())
      throw Error('Invalid workspace marker path.');
    file = path.join(file, part);
  }
  const stat = inspect(parts.length);
  if (!stat.isFile() || stat.nlink !== 1n || fs.realpathSync.native(file) !== file ||
      String(stat.size) !== marker.size || String(stat.mtimeNs) !== marker.modified) changed();
}
async function handle(request, token, picker, output) {
  verifyWorkspaceMarker(request);
  verifyTestFolder(request);
  const roots = request.folders?.length ? request.folders :
    request.root ? [[request.root, path.basename(request.root)]] : undefined;
  const call = {
    // A deferred command has its own edit transaction after registration.
    editor:snapshot(request.doc), messages:[], canEdit:!request.activateOnly,
    folders:roots?.map(([file,name],index) => ({uri:Uri.file(file), name, index}))
  };
  if (request.test) {
    if (!extension || request.doc || request.command) throw Error('Unexpected test request');
    // A test action neither shares editor contents nor fires editor events.
    const tests = await calls.run({...call, canEdit:false}, () => testing.execute(request.test, token));
    return {tests, messages:call.messages};
  }
  if (request.tree) {
    if (!extension || request.doc || request.command || request.treeCommand)
      throw Error('Unexpected tree request');
    const tree = await calls.run({...call, canEdit:false}, () => trees.read(request.tree));
    return {tree, messages:call.messages};
  }
  calls.run({...call, canEdit:false}, () => observe(request.doc, call));
  try {
    call.output = output;
    await calls.run(call, async () => {
      if (!extension) {
        const folder = path.dirname(request.manifest), pkg = require(request.manifest);
        trees.manifest(pkg);
        titles = new Map((pkg.contributes?.commands || []).map(c => [c.command,c.title]));
        extension = require(request.entry);
        await extension.activate({subscriptions, extensionPath:folder, extensionUri:Uri.file(folder), asAbsolutePath:p => path.resolve(folder,p)});
      } else if (request.treeCommand) await trees.execute(request.treeCommand);
      else {
        call.picker = picker;
        if (call.editor && request.editorSettings)
          call.configuration = commandSettings(request.editorSettings, request.doc.path);
        await api.commands.executeCommand(request.command);
      }
    });
  } finally {
    call.canEdit = false;
    delete call.output;
    delete call.configuration;
  }
  return {messages:call.messages, edited:call.edited};
}
async function respond(seq, request, token, picker) {
  let reply;
  const output = !request.testFolder && (request.entry || request.command || request.treeCommand)
    ? outputs.begin() : undefined;
  try { reply = await handle(request, token, picker, output); }
  catch (error) { reply = {error:display(error)}; }
  // Even a fire-and-forget call cannot leave a dialog for the next command.
  if (picker) await picker.close();
  try { reply.controllers = testing.list(); }
  catch (error) { reply = {error:display(error)}; }
  reply.seq = seq;
  reply.views = trees.catalog();
  reply.commands = [...commands.keys()].map(id => [id, display(titles?.get(id) || id)]);
  if (output && !picker?.cancelled && reply.error === undefined) reply.channels = output.finish();
  send(JSON.stringify(reply) + '\n');
}
return (async () => {
  let pending;
  for await (const line of requests) {
    const [seq, request] = JSON.parse(line);
    // Out-of-band answers and cancellations never start another command.
    if (seq === 0) {
      if (pending?.seq === request) pending.cancel?.();
      else pending?.picker?.answer(request);
      continue;
    }
    if (pending) {
      await pending.done;
      pending = undefined;
    }
    if (request.test) {
      const source = testCancellation();
      pending = {seq, cancel:source.cancel,
        done:respond(seq, request, source.token).finally(source.close)};
    } else if (typeof request.command === 'string' && extension) {
      const picker = commandPicker(seq);
      pending = {seq, picker, done:respond(seq, request, undefined, picker)};
    } else await respond(seq, request);
  }
  await pending?.done;
  await extension?.deactivate?.();
  for (const item of subscriptions.reverse()) item.dispose?.();
})();
