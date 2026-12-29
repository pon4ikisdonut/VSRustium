const v = require('vscode');
const assert = require('node:assert/strict');

exports.activate = async () => {
  const active = v.window.activeTextEditor;
  if (active) assert.equal(active.selections.length, 1);
  if (active) assert.equal(await active.insertSnippet(new v.SnippetString('wrong')), false);
  const report = ok => v.window.showInformationMessage(ok ? 'Inserted' : 'Not inserted');
  v.commands.registerCommand('selection.snippet', async () => {
    const editor = v.window.activeTextEditor;
    const doc = editor.document, uri = doc.uri;
    const tag = new v.SnippetString().appendText('<').appendPlaceholder('tag')
      .appendText('>\n').appendPlaceholder('🌙').appendText('\n</')
      .appendTabstop(1).appendText('>').appendTabstop(0);
    const ok = await editor.insertSnippet(tag);
    if (ok) {
      assert.equal(editor, v.window.activeTextEditor);
      assert.equal(editor.document, doc);
      assert.equal(doc.uri, uri);
      assert.equal(doc.getText(editor.selection), 'tag');
    }
    assert.equal(await editor.edit(b => b.insert(new v.Position(0, 0), 'wrong')), false);
    report(ok);
  });
  v.commands.registerCommand('selection.snippetRange', async () => {
    const editor = v.window.activeTextEditor;
    const literal = new v.SnippetString().appendText('$CLIPBOARD } \\');
    report(await editor.insertSnippet(literal, new v.Range(0, 2, 0, 4), {keepWhitespace:true}));
  });
  v.commands.registerCommand('selection.snippetPosition', async () => {
    const editor = v.window.activeTextEditor;
    report(await editor.insertSnippet(new v.SnippetString('($0)'), new v.Position(2, 2)));
  });
  v.commands.registerCommand('selection.snippetAfterShow', async () => {
    const doc = v.window.activeTextEditor.document;
    const version = doc.version;
    const shown = await v.window.showTextDocument(doc.uri, {selection:new v.Range(2, 0, 2, 2)});
    assert.equal(doc.getText(shown.selection), '🦀');
    assert(await shown.insertSnippet(new v.SnippetString('${1:🪐}-$1$0')));
    assert.equal(doc.getText(shown.selection), '🪐');
    assert.equal(doc.lineAt(2).text, '🪐-🪐Z');
    assert.equal(shown.selection, shown.selections[0]);
    assert.equal(shown.selection.active.character, 2);
    assert.equal(shown.selection.active.line, 2);
    assert(doc.version > version && doc.isDirty);
    assert.equal(await shown.insertSnippet(new v.SnippetString('wrong')), false);
    await assert.rejects(v.window.showTextDocument(doc), /active command/);
    report(true);
  });
  v.commands.registerCommand('selection.snippetReject', async () => {
    const editor = v.window.activeTextEditor;
    const snippet = new v.SnippetString('wrong');
    assert.equal(await active.insertSnippet(snippet), false);
    assert.throws(() => snippet.appendPlaceholder(() => 'wrong'), /text/);
    await assert.rejects(editor.insertSnippet(snippet, [editor.selection]), /one Position/);
    await assert.rejects(editor.insertSnippet(snippet, new v.Position(0, 1)), /UTF-16/);
    await assert.rejects(editor.insertSnippet(snippet, new v.Range(2, 1, 2, 2)), /UTF-16/);
    await assert.rejects(editor.insertSnippet(new v.SnippetString('x'.repeat(8193))), /8192/);
    await assert.rejects(editor.insertSnippet(snippet, undefined, {undoStopBefore:false}), /undo/);
    await assert.rejects(editor.insertSnippet(new v.SnippetString('\ud800')), /valid/);
    report(await editor.insertSnippet(new v.SnippetString('prefix $CLIPBOARD')));
  });
  const show = v.window.showTextDocument;
  await assert.rejects(show(active?.document), /active command/);
  v.commands.registerCommand('selection.show', async () => {
    const doc = v.window.activeTextEditor.document;
    const selection = doc.lineAt(Math.min(2, doc.lineCount - 1)).range;
    await show(doc, {selection});
  });
  v.commands.registerCommand('selection.showChecks', async () => {
    const editor = v.window.activeTextEditor, doc = editor.document;
    assert(doc.isDirty);
    await assert.rejects(show(active.document), /current document/);
    await assert.rejects(show(active.document.uri), /current document/);
    await assert.rejects(show(v.Uri.file(doc.fileName + '.other')), /current document/);
    await assert.rejects(show({...doc}), /current document/);
    await assert.rejects(show(doc, {preview:true}), /Only selection/);
    await assert.rejects(show(doc, 2), /Only selection/);
    await assert.rejects(show(doc, {selection:new v.Range(0, 1, 0, 2)}), /UTF-16/);
    await assert.rejects(show(doc, {selection:new v.Range(0, 0, 0, 100)}), /outside/);
    const previous = editor.selections;
    assert.equal(await show(doc, undefined, true), editor);
    assert.equal(editor.selections, previous);
    assert.equal(previous.length, 2);
    const selection = new v.Range(1, 0, 2, 2);
    const result = await show(doc.uri, {selection, preserveFocus:true});
    assert.equal(result, editor);
    assert.equal(result, v.window.activeTextEditor);
    assert.equal(result.selections.length, 1);
    assert.equal(result.selections[0], result.selection);
    assert(result.selection instanceof v.Selection && result.selection.isEqual(selection));
    assert.equal(doc.getText(result.selection), 'x日y\n🦀');
    v.window.showInformationMessage('Selection confirmed');
  });
  v.commands.registerCommand('selection.showEdit', async () => {
    const doc = v.window.activeTextEditor.document;
    const shown = await show(doc, {selection:new v.Range(2, 0, 2, 2)});
    assert(await shown.edit(b => b.replace(shown.selection, 'ok')));
    await assert.rejects(show(doc), /after an edit/);
  });
  v.commands.registerCommand('selection.staleShow', async () => {
    const editor = v.window.activeTextEditor;
    await assert.rejects(show(editor.document, {selection:new v.Range(0, 0, 0, 0)}), /changed/);
    assert.equal(await editor.edit(b => b.insert(new v.Position(0, 0), 'wrong')), false);
    v.window.showInformationMessage('Navigation rejected');
  });
  v.commands.registerTextEditorCommand('selection.words', (editor, builder) => {
    const doc = editor.document, seen = new Set();
    for (const {active} of editor.selections) {
      const word = doc.getWordRangeAtPosition(active);
      if (!word) continue;
      const at = doc.offsetAt(word.start);
      if (seen.has(at)) continue;
      seen.add(at);
      builder.replace(word, doc.getText(word).toUpperCase());
    }
    v.window.showInformationMessage('Words: ' + seen.size);
  });
  v.commands.registerCommand('selection.rangeChecks', async () => {
    const editor = v.window.activeTextEditor, doc = editor.document;
    const p = (line, character) => new v.Position(line, character);
    const word = (line, column, pattern) => doc.getWordRangeAtPosition(p(line, column), pattern);
    const start = p(0, 3), end = start.translate({characterDelta:10});
    assert.equal(start.with(), start);
    assert.equal(end.translate(0, -10).compareTo(start), 0);
    assert(end.isAfter(start) && start.isBeforeOrEqual(start));
    assert.throws(() => start.translate(-1));
    assert.throws(() => doc.validatePosition({line:NaN, character:0}));
    assert.throws(() => doc.validateRange({start}));
    assert.equal(doc.validatePosition(start), start);
    assert(doc.validatePosition({line:-1, character:10}).isEqual(p(0, 0)));
    assert(doc.validatePosition(start.with({line:1})).isEqual(p(1, 0)));
    assert(doc.validatePosition(p(8, 0)).isEqual(p(3, 3)));
    const left = word(0, 13);
    assert(left instanceof v.Range && left.isEqual(new v.Range(end, start)));
    assert.equal(doc.validateRange(left), left);
    assert.equal(left.with({start}), left);
    assert.equal(doc.getText(left), 'alpha_beta');
    assert.equal(doc.getText(word(0, 14)), 'foo');
    assert.equal(doc.getText(word(0, 19)), '-12.5ms');
    assert.equal(doc.getText(word(0, 99)), '-12.5ms');
    assert.equal(word(0, 18), undefined);
    assert.equal(word(1, 0), undefined);
    assert.equal(doc.getText(word(2, 10)), '🦀');
    assert.equal(doc.getText(word(0, 1, /./u)), '🚀');
    assert.equal(word(0, 1, /./), undefined);
    assert(doc.positionAt(27).isEqual(p(0, 26)));
    assert.equal(doc.offsetAt(p(2, 0)), 29);
    assert.equal(doc.offsetAt(p(10, 0)), doc.getText().length);
    const tail = doc.validateRange(new v.Range(3, 0, 40, 0));
    assert.equal(doc.getText(tail), 'end');
    assert(left.contains(end) && left.contains(left.with(start.translate(0, 1))));
    assert(left.intersection(new v.Range(end, tail.end)).isEmpty);
    assert.equal(left.intersection(tail), undefined);
    assert(left.union(tail).isEqual(new v.Range(start, tail.end)));
    const custom = /[\p{L}-]+/gu;
    custom.lastIndex = 42;
    assert.equal(doc.getText(word(2, 6, custom)), 'тест-два');
    assert.equal(custom.lastIndex, 42);
    assert.equal(doc.getText(word(0, 12, /[a-z_]\w*/i)), 'alpha_beta');
    assert.throws(() => word(1, 0, /\w*/), /empty/);
    assert.throws(() => word(0, 8, /(?=a)/), /Unsupported/);
    assert.throws(() => word(0, 8, /(a+)+/), /Unsupported/);
    assert.throws(() => word(0, 8, new RegExp('x'.repeat(257))), /Unsupported/);
    await assert.rejects(editor.edit(b => b.insert(p(9, 0), 'wrong')), /Invalid position/);
    await assert.rejects(editor.edit(b => b.insert(p(0, 1), 'wrong')), /UTF-16/);
    await assert.rejects(editor.edit(b => {
      b.replace(left, 'partial');
      assert.throws(() => b.insert({line:-1, character:0}, 'wrong'), /Invalid position/);
    }), /Invalid position/);
    v.window.showInformationMessage('Word range checks passed');
  });
  v.commands.registerCommand('selection.upper', async () => {
    const editor = v.window.activeTextEditor;
    const {document, selection, selections} = editor;
    assert.equal(selection, selections[0]);
    const info = selections.map(s => {
      assert(s instanceof v.Selection);
      assert.equal(s.isReversed, s.active.isBefore(s.anchor));
      const {line, character} = s.active;
      return [line, character, s.isReversed, document.getText(s)];
    });
    await editor.edit(builder => {
      for (const s of selections) {
        builder.replace(s, s.isEmpty ? '•' : document.getText(s).toUpperCase());
      }
    });
    v.window.showInformationMessage(selections.length > 10 ? String(selections.length) : JSON.stringify(info));
  });
  v.commands.registerTextEditorCommand('selection.insert', (editor, builder) => {
    builder.insert(editor.selection.active, 'A');
    builder.insert(editor.selection.active, 'B');
  });
  v.commands.registerTextEditorCommand('selection.invalid', (editor, builder) => {
    builder.replace(editor.selection, 'partial');
    builder.insert(new v.Position(0, 1), 'split rocket');
  });
  v.commands.registerCommand('selection.boundary', async () => {
    const editor = v.window.activeTextEditor;
    const {start} = editor.selection;
    // One byte short of 2 MiB. A lone LF expands to CRLF in this document.
    await assert.rejects(editor.edit(b => b.insert(start, '\n')), /2 MiB/);
    await editor.edit(builder => {
      builder.insert(start, 'A');
      builder.replace(editor.selection, 'C');
      builder.insert(start, 'B');
    });
  });
};
