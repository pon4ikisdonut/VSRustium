const assert = require('node:assert/strict');
const v = require('vscode');
const pick = v.window.showQuickPick;
const input = v.window.showInputBox;
const insert = text => v.window.activeTextEditor.edit(edit => edit.insert(new v.Position(0, 0), text));

exports.activate = async () => {
  assert.equal(await pick(['during activation']), undefined);
  assert.equal(await input({prompt:'during activation'}), undefined);
  v.workspace.onDidChangeTextDocument(async () => {
    assert.equal(await pick(['during change']), undefined);
    assert.equal(await input(), undefined);
  });
  v.commands.registerCommand('fixture.pick', async () => {
    const first = {label:'Same', description:'one', detail:'ignored', secret:'private field'};
    const second = {label:'Same', description:'two', detail:'資料', secret:'second'};
    const items = [first, second];
    const selected = pick(items, {title:'Choose\u202e', placeHolder:'Row\nname', matchOnDetail:true});
    items.reverse();
    await assert.rejects(pick(['overlap']), /already/);
    await assert.rejects(input(), /already/);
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
    let called = false;
    for (const options of [{password:true}, {validateInput:() => { called = true; }},
        {valueSelection:[0,1]}, {value:'line\nbreak'}, {value:'bidi\u202e'}, {value:'x'.repeat(257)},
        {value:'\ud800'}, {title:'x'.repeat(257)}, {prompt:'x'.repeat(513)}, {placeHolder:42}]) {
      await assert.rejects(input(options));
    }
    await assert.rejects(input({}, {}));
    assert.equal(called, false);
    await v.window.showInformationMessage('limits ok');
  });
  v.commands.registerCommand('fixture.input', async () => {
    const pending = input({title:'Rename', prompt:'Name', placeHolder:'Enter a name', value:'old'});
    await assert.rejects(pick(['overlap']), /already/);
    await assert.rejects(input(), /already/);
    const first = await pending;
    if (first === undefined) {
      assert.equal(await input(), undefined);
      assert.equal(await pick(['after cancel']), undefined);
      await v.window.showInformationMessage('input cancelled');
      return insert('must not apply ');
    }
    assert.equal(first, '  雪Ω  ');
    assert.equal(await pick(['one']), 'one');
    assert.equal(await input(), '');
    assert.equal(await input({value:'last'}), 'last');
    await assert.rejects(input(), /4/);
    await assert.rejects(pick(['fifth']), /4/);
    await insert(first);
  });
};
