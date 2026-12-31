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
  command('extra', () => subscriptions.push(v.window.registerTreeDataProvider('fixture.extra', {
    getChildren:parent => parent ? [leaf] : [group],
    getTreeItem(element) {
      if (element === group)
        return new v.TreeItem({label:'Secondary'}, v.TreeItemCollapsibleState.Expanded);
      const item = new v.TreeItem(v.Uri.joinPath(v.workspace.workspaceFolders[0].uri, 'entry.js'));
      item.description = true;
      return item;
    }
  })));
  for (const name of ['cycle', 'limit', 'duplicate', 'changing', 'reset'])
    command(name, () => { mode = name; event.fire(); });
};
