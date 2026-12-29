const assert = require('node:assert/strict');
const v = require('vscode');
const pick = v.window.showQuickPick;
const insert = text => v.window.activeTextEditor.edit(edit => edit.insert(new v.Position(0, 0), text));

exports.activate = async () => {
  assert.equal(await pick(['during activation']), undefined);
  v.workspace.onDidChangeTextDocument(async () => {
    assert.equal(await pick(['during change']), undefined);
  });
  v.commands.registerCommand('fixture.pick', async () => {
    const first = {label:'Same', description:'one', detail:'ignored', secret:'private field'};
    const second = {label:'Same', description:'two', detail:'資料', secret:'second'};
    const items = [first, second];
    const selected = pick(items, {title:'Choose\u202e', placeHolder:'Row\nname', matchOnDetail:true});
    items.reverse();
    await assert.rejects(pick(['overlap']), /already/);
    const item = await selected;
    if (!item) {
      await v.window.showInformationMessage('cancelled');
      return insert('must not apply ');
    }
    assert.strictEqual(item, second);
    const followup = await pick(['alpha', 'beta']);
    if (followup === undefined) return;
    await insert(item.secret + ':' + followup + ' ');
  });
  v.commands.registerCommand('fixture.limits', async () => {
    await assert.rejects(pick(['option'], {canPickMany:true}));
    await assert.rejects(pick(Promise.resolve(['async'])));
    await assert.rejects(pick(Array(129).fill('opt')));
    await assert.rejects(pick(['a'.repeat(257)]));
    await assert.rejects(pick(Array(128).fill({label:'x', detail:'y'.repeat(512)})));
    await assert.rejects(pick([{label:'x'}, 'mixed']));
    assert.equal(await pick([]), undefined);
    await v.window.showInformationMessage('limits ok');
  });
};
