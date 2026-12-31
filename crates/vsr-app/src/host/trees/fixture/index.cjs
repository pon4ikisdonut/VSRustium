const v = require('vscode');
const assert = require('node:assert/strict');
exports.activate = ({subscriptions}) => {
  const output = v.window.createOutputChannel('Tree actions');
  subscriptions.push(output);
  const event = new v.EventEmitter(), group = {}, leaf = {}, other = {};
  leaf.self = leaf; // Test command arguments must not cross the JSON boundary.
  let change = 0, visits = 0, mode = '';
  const provider = {
    onDidChangeTreeData:event.event,
    async getChildren(element) {
      output.appendLine('read');
      assert.equal(v.window.activeTextEditor, undefined);
      assert.ok(v.workspace.workspaceFolders?.length);
      if (element === undefined) {
        ++visits;
        if (mode === 'limit') return Array(513).fill(group);
        if (mode === 'duplicate') return [leaf, leaf];
        if (mode === 'changing') event.fire();
        return [group];
      }
      assert.equal(element, group);
      return mode === 'cycle' ? [element] : [leaf, other];
    },
    getTreeItem(element) {
      const branch = element === group;
      const item = new v.TreeItem(branch ? 'Group' : element === leaf ? 'Insert' : 'Unavailable',
        branch ? v.TreeItemCollapsibleState.Collapsed : v.TreeItemCollapsibleState.None);
      item.id = branch ? 'group' : element === leaf ? 'leaf' : 'other';
      item.description = branch ? 'Version ' + change + ' / ' + visits : 'Node 👋';
      item.tooltip = {value:'Plain <b>text</b>'};
      if (!branch) item.command = {
        command:element === leaf ? 'fixture.apply' : 'workbench.action.quit',
        title:'Insert a prefix', arguments:[element]
      };
      return item;
    }
  };
  const registration = v.window.registerTreeDataProvider('fixture.view', provider);
  assert.throws(() => v.window.registerTreeDataProvider('fixture.view', provider));
  subscriptions.push(event, registration, v.tests.createTestController('fixture.tests', 'Fixture tests'));
  function command(id, fn) {
    const handler = v.commands.registerCommand('fixture.' + id, fn);
    subscriptions.push(handler);
    return handler;
  }
  const apply = command('apply', async element => {
    assert.equal(element, leaf);
    output.appendLine('apply');
    await v.window.activeTextEditor.edit(edit => edit.insert(new v.Position(0, 0), 'ok '));
    ++change;
    event.fire(group);
  });
  command('replace', () => {
    apply.dispose();
    command('apply', () => assert.fail('stale binding executed'));
  });
  command('later', () => setTimeout(() => {
    ++change;
    for (let i = 0; i < 50; ++i) event.fire();
  }, 30));
  command('dispose', () => registration.dispose());
  let extra;
  command('extra', () => {
    let child, changes = 0;
    const treeDataProvider = {
      onDidChangeTreeData:event.event,
      getChildren(parent) {
        if (!parent) return [group];
        if (view.selection.length && view.selection[0] !== group)
          assert.equal(view.selection[0], child);
        child = {self:leaf}; // A fresh object with a stable item ID on each refresh.
        return [child];
      },
      getTreeItem(element) {
        if (element === group)
          return new v.TreeItem({label:'Secondary'}, v.TreeItemCollapsibleState.Expanded);
        const item = new v.TreeItem(v.Uri.joinPath(v.workspace.workspaceFolders[0].uri, 'entry.js'));
        item.id = 'entry';
        item.description = true;
        item.command = {command:'fixture.apply', title:'Insert a prefix', arguments:[leaf]};
        return item;
      }
    };
    assert.throws(() => v.window.createTreeView('fixture.extra', {treeDataProvider, canSelectMany:true}));
    const view = extra = v.window.createTreeView('fixture.extra', {treeDataProvider});
    assert.deepEqual(view.selection, []);
    assert.throws(() => v.window.registerTreeDataProvider('fixture.extra', treeDataProvider));
    const removed = view.onDidChangeSelection(() => assert.fail('disposed listener'));
    removed.dispose();
    view.onDidChangeSelection(({selection}) => {
      assert.equal(v.window.activeTextEditor, undefined);
      assert.equal(view.selection[0], selection[0]);
      const name = !selection.length ? 'none' : selection[0] === group ? 'Secondary' : 'entry.js';
      if (name === 'entry.js') assert.equal(selection[0], child);
      v.window.showInformationMessage('Selection ' + ++changes + ': ' + name);
    });
    for (const [listen, name] of [[view.onDidExpandElement, 'Expanded'], [view.onDidCollapseElement, 'Collapsed']])
      listen(({element}) => {
        assert.equal(v.window.activeTextEditor, undefined);
        assert.equal(element, group);
        assert.ok(!view.selection.length || view.selection[0] === group);
        v.window.showInformationMessage(name);
      });
    subscriptions.push(view);
  });
  command('disposeExtra', () => {
    if (!extra) return;
    extra.dispose();
    extra.dispose();
    assert.deepEqual(extra.selection, []);
  });
  for (const name of ['cycle', 'limit', 'duplicate', 'changing', 'reset'])
    command(name, () => { mode = name; event.fire(); });
};
