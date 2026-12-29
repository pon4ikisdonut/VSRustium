const v = require('vscode');
const assert = require('node:assert/strict');

exports.activate = () => {
  const active = v.window.activeTextEditor;
  if (active) assert.equal(active.selections.length, 1);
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
