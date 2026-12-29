// Only literal text, numbered fields and flat text placeholders are
// supported. Rust validates the complete grammar before changing the buffer.
function snippetText(value) {
  if (typeof value !== 'string') throw TypeError('Expected snippet text');
  return value.replace(/[\\$}]/g, '\\$&');
}
function fieldNumber(index, first) {
  if (!Number.isInteger(index) || index < first || index > 999)
    throw RangeError('Invalid snippet field number');
  return index;
}
class SnippetString {
  #next = 1;
  constructor(value = '') {
    if (typeof value !== 'string') throw TypeError('Expected a snippet string');
    this.value = value;
  }
  appendText(text) {
    this.value += snippetText(text);
    return this;
  }
  appendTabstop(number = this.#next++) {
    this.value += '$' + fieldNumber(number, 0);
    return this;
  }
  appendPlaceholder(text, number = this.#next++) {
    this.value += '$' + '{' + fieldNumber(number, 1) + ':' + snippetText(text) + '}';
    return this;
  }
}

async function insertSnippet(snippet, location, options) {
  const call = calls.getStore(), bound = showTargets.get(this);
  if (!call?.canEdit || !call.picker || !call.configuration || !bound ||
      call.editor !== this || !currentDocument(this, bound) || this.selections.length !== 1)
    return false;
  if (!(snippet instanceof SnippetString)) throw TypeError('Expected SnippetString');
  const body = snippet.value;
  if (typeof body !== 'string' || !body || Buffer.byteLength(body) > 8192 || /[\ud800-\udfff]/u.test(body))
    throw RangeError('Expected 1 to 8192 bytes of valid snippet text');
  if (options !== undefined && (!options || typeof options !== 'object' ||
      ![Object.prototype, null].includes(Object.getPrototypeOf(options)) ||
      Reflect.ownKeys(options).some(k =>
        !['undoStopBefore', 'undoStopAfter', 'keepWhitespace'].includes(k) || options[k] !== true)))
    throw TypeError('Only separate undo steps and preserved whitespace are supported');
  let selection;
  if (location !== undefined) {
    if (location instanceof Position) location = new Range(location, location);
    if (!(location instanceof Range)) throw TypeError('Expected one Position or Range');
    const start = bound.offset(location.start), end = bound.offset(location.end);
    if (start > end) throw RangeError('Reversed snippet range');
    bound.exact(start);
    bound.exact(end);
    selection = [start, end];
  }
  if (call.showing || call.editing || call.edited !== undefined || !call.canEdit) return false;
  // This is the command's final editor operation. Return the native result,
  // not a speculative success from the JS snapshot.
  call.canEdit = false;
  const result = await call.picker.insert({
    version:bound.version, dirty:bound.dirty, snippet:body, selection, preserveFocus:false
  });
  if (!result) return false;
  bound.applied(result);
  return true;
}
