'use strict';
const assert = require('node:assert/strict');
const v = require('vscode');
const read = v.workspace.getConfiguration;
const register = v.commands.registerCommand;
const note = v.window.showInformationMessage;

exports.activate = () => {
  const activation = read('editor');
  assert.equal(activation.get('tabSize', -1), -1);
  let event, saved, release, late;
  const observe = () => { event = read('editor').get('tabSize', 'empty'); };
  v.window.onDidChangeActiveTextEditor(observe);
  v.workspace.onDidChangeTextDocument(observe);

  register('settings.read', async () => {
    const uri = v.window.activeTextEditor.document.uri;
    const cfg = read('editor', uri);
    await Promise.resolve();
    assert.equal(activation.has('tabSize'), false);
    assert.equal(cfg.get('tabSize', 0), 6);
    assert.equal(cfg.get('insertSpaces', true), false);
    assert.equal(cfg.has('insertSpaces'), true);
    assert.equal(cfg.get('wordWrap'), 'on');
    assert.equal(read('editor.minimap', v.Uri.file(uri.fsPath)).get('enabled', true), false);
    assert.equal(read().get('editor.tabSize'), 6);
    assert.equal(read('').get('editor.minimap.enabled'), false);
    assert.equal(read().get('editor').minimap.enabled, false);
    assert.equal(cfg.get('semanticHighlighting.enabled'), false);
    assert.equal(cfg.get('inlayHints.enabled'), 'off');
    assert.equal(cfg.update, undefined);
    assert.equal(cfg.inspect, undefined);
    assert.equal(v.workspace.onDidChangeConfiguration, undefined);
    assert.throws(() => { cfg.tabSize = 9; }, TypeError);
    assert.throws(() => { cfg.get('minimap').enabled = true; }, TypeError);
    const sentinel = {};
    for (const key of ['fontFamily','formatOnSave','unknown','tabSize.foo','wordWrap.length',
      '__proto__','constructor','toString','minimap.__proto__','minimap..enabled','']) {
      assert.equal(cfg.has(key), false);
      assert.equal(cfg.get(key, sentinel), sentinel);
    }
    for (const key of ['files','terminal.integrated.shell','secret','[rust]','workbench','editor.unknown'])
      assert.equal(read().has(key), false);
    for (const other of [null, {}, {uri}, {languageId:'rust'}, {...uri, scheme:'untitled'},
        {...uri, query:'q'}, v.Uri.file(uri.fsPath + '.other'), v.workspace.workspaceFolders[0].uri])
      assert.equal(read('editor', other).get('tabSize', -1), -1);
    saved = {cfg, uri, nested:cfg.get('minimap')};
    late = new Promise(resolve => { release = resolve; }).then(() => [
      read('editor').get('tabSize'), cfg.get('tabSize'), saved.nested.enabled
    ]);
    await note('settings reviewed');
  });

  register('settings.changed', async () => {
    release();
    assert.deepEqual(await late, [undefined, undefined, undefined]);
    assert.equal(saved.cfg.has('tabSize'), false);
    assert.equal(saved.cfg.tabSize, undefined);
    assert.equal(saved.nested.enabled, undefined);
    assert.equal(event, 'empty');
    assert.equal(read('editor', saved.uri).get('tabSize'), undefined);
    assert.equal(read('editor').get('tabSize'), 2);
    assert.equal(read('editor').get('insertSpaces'), true);
    await note('settings refreshed');
  });

  register('settings.edit', async () => {
    const size = read('editor').get('tabSize');
    await v.window.activeTextEditor.edit(edit => edit.insert(new v.Position(0, 0), String(size)));
    await note('settings edit');
  });

  register('settings.empty', async () => {
    assert.equal(read().has('editor'), false);
    assert.equal(read('editor').get('tabSize', -1), -1);
    await note('no editor settings');
  });
};
