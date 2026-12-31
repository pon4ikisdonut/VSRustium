// Channel handles live with this Node process. Only a successful activation
// or explicit command can publish changes. AsyncLocalStorage keeps timers
// from borrowing the next command's transaction.
function outputChannels(calls, display) {
  let live = new Set(), next = 0;
  function begin() {
    const ids = new Set(live), ops = [];
    let bytes = 0;
    return {
      ids,
      record(op) {
        const n = Buffer.byteLength(op.text ?? '');
        if (ops.length >= 128 || bytes + n > 65536)
          throw Error('Output limit per request: 128 actions and 64 KiB');
        ops.push(op);
        bytes += n;
      },
      finish() {
        live = ids;
        return ops;
      }
    };
  }
  function create(name, languageId) {
    if (typeof name !== 'string' || !name.trim() || Buffer.byteLength(name) > 96 ||
        (languageId !== undefined && (typeof languageId !== 'string' || !languageId.trim())))
      throw Error('Expected a text output channel name (up to 96 bytes) and optional language ID');
    const batch = calls.getStore()?.output;
    // Providers and late callbacks get an inert handle, never an identity
    // that a future invocation can adopt.
    let id = 0;
    if (batch) {
      if (batch.ids.size >= 8 || next >= 0xffffffff) throw Error('At most 8 active output channels');
      id = ++next;
      batch.record({op:'create', id, name:display(name)});
      batch.ids.add(id);
    }
    function record(op) {
      const current = calls.getStore()?.output;
      if (!current || !id) return;
      if (!current.ids.has(id)) {
        if (op.op === 'dispose') return;
        throw Error('Output channel is closed');
      }
      if (op.op === 'write' && !op.replace && !op.text) return;
      current.record({...op, id});
      if (op.op === 'dispose') current.ids.delete(id);
    }
    function write(value, replace, line) {
      if (typeof value !== 'string') throw Error('Expected text for an output channel');
      if (value.length > 65536) throw Error('Output exceeds 64 KiB');
      record({op:'write', replace, text:display(value) + (line ? '\n' : '')});
    }
    return Object.freeze({
      name,
      append(value) { write(value, false, false); },
      appendLine(value) { write(value, false, true); },
      replace(value) { write(value, true, false); },
      clear() { write('', true, false); },
      show(column, preserveFocus) {
        const preserve = typeof column === 'boolean' ? column : preserveFocus === true;
        record({op:'show', preserve});
      },
      hide() { record({op:'hide'}); },
      dispose() { record({op:'dispose'}); }
    });
  }
  return {create, begin};
}
