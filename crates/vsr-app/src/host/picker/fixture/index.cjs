const assert = require('node:assert/strict');
const v = require('vscode');
const pick = v.window.showQuickPick;
const input = v.window.showInputBox;
const info = v.window.showInformationMessage;
const warn = v.window.showWarningMessage;
const error = v.window.showErrorMessage;
const insert = text => v.window.activeTextEditor.edit(edit => edit.insert(new v.Position(0, 0), text));

exports.activate = async () => {
  assert.equal(await pick(['during activation']), undefined);
  assert.equal(await pick(['during activation'], {canPickMany:true}), undefined);
  assert.equal(await input({prompt:'during activation'}), undefined);
  assert.equal(await warn('activation notice', 'not interactive'), undefined);
  v.workspace.onDidChangeTextDocument(async () => {
    assert.equal(await pick(['during change']), undefined);
    assert.equal(await pick(['during change'], {canPickMany:true}), undefined);
    assert.equal(await input(), undefined);
    assert.equal(await info('change notice', 'not interactive'), undefined);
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
  v.commands.registerCommand('fixture.many', async () => {
    const first = {label:'Same', description:'one', picked:true, secret:'first',
      toJSON() { throw Error('QuickPickItem must stay in Node'); }};
    const second = {label:'Same', description:'two', detail:'資料', secret:'second'};
    const third = {label:'Other', description:'zeta', picked:true};
    const items = [first, second, third];
    const options = {canPickMany:true, matchOnDescription:true, matchOnDetail:true};
    const pending = pick(items, {...options, title:'Select one and two'});
    items.reverse();
    await assert.rejects(input(), /already/);
    const selected = await pending;
    if (selected === undefined) {
      assert.equal(await pick(['after cancel'], options), undefined);
      await info('many cancelled');
      return insert('must not apply ');
    }
    assert.equal(selected.length, 2);
    assert.strictEqual(selected[0], first);
    assert.strictEqual(selected[1], second);
    assert.deepEqual(await pick(['x', 'dup', 'dup'], {...options, title:'Select first and last'}), ['x', 'dup']);
    assert.deepEqual(await pick(['none'], {...options, title:'Accept empty'}), []);
    const stale = {label:'Before', picked:true};
    const changed = pick([stale], {...options, title:'Reject stale label'});
    stale.label = 'After';
    await assert.rejects(changed, /changed/);
    await assert.rejects(pick(['fifth'], options), /4/);
    await insert(selected[0].secret + ':' + selected[1].secret + ' ');
  });
  v.commands.registerCommand('fixture.limits', async () => {
    await assert.rejects(pick(['option'], {canPickMany:'true'}));
    await assert.rejects(pick([{label:'x', picked:1}], {canPickMany:true}));
    await assert.rejects(pick([{label:'x', kind:-1}], {canPickMany:true}));
    await assert.rejects(pick(['x'], {canPickMany:true}, {}));
    await assert.rejects(pick(['x'], {canPickMany:true, onDidSelectItem:() => {}}));
    await assert.rejects(pick(Array(129).fill('opt'), {canPickMany:true}));
    await assert.rejects(pick(Array(128).fill({label:'x', detail:'y'.repeat(512)}), {canPickMany:true}));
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
    for (const actions of [
      [null], [[]], [{}], [{modal:true, detail:'unsupported'}, 'ok'], [{modal:false}],
      [{title:'close', isCloseAffordance:true}], [{title:'one'}, 'two'], ['one', {title:'two'}],
      [''], ['\u200b'], ['a\nb'], ['abc\u202e'], ['\ud800'], ['x'.repeat(129)],
      ['ok', ' ok '], ['é', 'e\u0301'], Array.from({length:9}, (_,i) => String(i))
    ]) await assert.rejects(warn('bad', ...actions));
    await assert.rejects(error('🚀'.repeat(1025), 'ok'));
    await assert.rejects(info('  ', 'ok'));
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
  v.commands.registerCommand('fixture.message', async () => {
    const first = {title:'Skip'};
    const second = {title:'Apply', isCloseAffordance:false, secret:'private',
      toJSON() { throw Error('MessageItem must stay in Node'); }};
    const items = [first, second];
    const pending = warn('Review [inert](command:fixture.pick)', ...items);
    items.reverse();
    await assert.rejects(input(), /already/);
    await assert.rejects(pick(['overlap']), /already/);
    await assert.rejects(error('overlap', 'ok'), /already/);
    const selected = await pending;
    if (selected === undefined) {
      assert.equal(await warn('closed', 'again'), undefined);
      assert.equal(await input(), undefined);
      await info('message cancelled');
      return insert('must not apply ');
    }
    assert.strictEqual(selected, second);
    assert.equal(await error('Failed once', 'Retry', 'Skip'), 'Retry');
    assert.equal(await info('Ready', 'Continue'), 'Continue');
    assert.equal(await pick(['final']), 'final');
    await assert.rejects(info('fifth', 'no'));
    await insert(selected.secret + ' ');
  });
  v.commands.registerCommand('fixture.changed', async () => {
    const item = {title:'Before'};
    const pending = info('Choose', item);
    item.title = 'After';
    await assert.rejects(pending, /changed/);
    await info('changed action rejected');
  });
};
