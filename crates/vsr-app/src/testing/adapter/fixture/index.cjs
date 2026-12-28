// A small real adapter for a saved plain-text arithmetic exercise. No npm,
// child processes, generated files or network connections are needed.
const v = require('vscode');
const assert = require('node:assert/strict');
const fs = require('node:fs');

exports.activate = ({subscriptions}) => {
  const controller = v.tests.createTestController('fixture.math', 'Fixture');
  subscriptions.push(controller);
  const uri = v.Uri.joinPath(v.workspace.workspaceFolders[0].uri, 'задачи maths.txt');
  const rows = () => fs.readFileSync(uri.fsPath, 'utf8').trimEnd().split(/\r?\n/);
  let refreshes = 0, mode, observed;
  async function pause(token) {
    const receiver = {}, disposables = [];
    let removed = false;
    token.onCancellationRequested(() => { removed = true; }).dispose();
    await new Promise(resolve => {
      token.onCancellationRequested(function () {
        assert.equal(this, receiver);
        assert.equal(token.isCancellationRequested, true);
        assert.equal(v.workspace.workspaceFolders[0].uri.fsPath, require('node:path').dirname(uri.fsPath));
        resolve();
      }, receiver, disposables);
    });
    assert.equal(disposables.length, 1);
    disposables[0].dispose();
    await new Promise(resolve => token.onCancellationRequested(resolve));
    assert.equal(removed, false);
    observed = mode;
    mode = undefined;
  }
  function test(id, title, line) {
    const item = controller.createTestItem(id, title, uri);
    item.range = new v.Range(line, 0, line, 1);
    return item;
  }

  controller.refreshHandler = async token => {
    assert.equal(v.window.activeTextEditor, undefined);
    assert.equal(token.isCancellationRequested, false);
    if (mode === 'cancelRefresh') return pause(token);
    assert.equal(rows().length, 5);
    const first = controller.createTestItem('a/b', 'Arithmetic', uri);
    first.children.replace([
      test('x', 'Pass ' + ++refreshes, 1), test('y', 'Fail', 2), test('z', 'Skip', 3)
    ]);
    const other = controller.createTestItem('a', 'Again', uri);
    other.canResolveChildren = true;
    const empty = controller.createTestItem('empty', 'Lazy group without children');
    empty.canResolveChildren = true;
    controller.items.replace([first, other, empty]);
  };
  controller.resolveHandler = async item => {
    if (!item || item.id === 'empty') return;
    item.children.add(test('b/x', 'Sibling', 4));
    item.children.add(test('x', 'Repeated', 4));
  };

  const details = new WeakMap();
  async function runProfile(request, token) {
    assert.equal(v.window.activeTextEditor, undefined);
    assert.equal(request.continuous, false);
    assert.equal(token.isCancellationRequested, false);
    assert.ok(request.include.length);
    if (mode === 'hang') return new Promise(() => {});
    if (mode === 'throw') throw Error('Fixture profile error');
    const run = controller.createTestRun(request);
    const text = rows(), visited = new Set();
    try {
      assert.equal(run.token, token);
      if (mode === 'cancelRun') {
        run.appendOutput('discard me');
        await pause(token);
        run.failed(request.include[0], new v.TestMessage('discard me'));
        return;
      }
      if (observed) {
        run.appendOutput('Observed ' + observed + '\r\n');
        observed = undefined;
      }
      for (const item of request.include) {
        assert.equal(item.parent.children.get(item.id), item);
        run.enqueued(item);
        run.started(item);
        run.appendOutput(item.parent.id + ' → ' + item.id + '\r\n');
        const line = item.range.start.line;
        if (text[line] === 'skip') {
          run.skipped(item);
          continue;
        }
        visited.add(line);
        const [left, right, expected] = text[line].split(/ \+ | = /).map(Number);
        if (left + right === expected) run.passed(item);
        else {
          const message = v.TestMessage.diff('Wrong sum', String(expected), String(left + right));
          message.location = new v.Location(uri, item.range);
          run.failed(item, [message]);
        }
      }
      if (request.profile.kind === v.TestRunProfileKind.Coverage) {
        const data = [1, 2, 4].map(line =>
          new v.StatementCoverage(visited.has(line), new v.Position(line, 0)));
        data.push(new v.DeclarationCoverage('unused', true, new v.Position(0, 0)));
        data.push(new v.BranchCoverage(true, new v.Position(3, 0)));
        const file = v.FileCoverage.fromDetails(uri, data);
        details.set(file, data);
        run.addCoverage(file);
      }
    } finally {
      run.end();
    }
  }
  controller.createRunProfile('Check', v.TestRunProfileKind.Run, runProfile, true);
  const profile = controller.createRunProfile('Lines', v.TestRunProfileKind.Coverage, runProfile, true);
  profile.loadDetailedCoverage = async (run, file, token) => {
    assert.equal(run.token, token);
    if (mode === 'cancelDetails') await pause(token);
    return details.get(file);
  };
  for (const action of ['throw', 'hang', 'dispose', 'change', 'cancelRefresh', 'cancelRun', 'cancelDetails']) {
    subscriptions.push(v.commands.registerCommand('fixture.' + action, () => {
      if (action === 'dispose') controller.dispose();
      else if (action === 'change') controller.items.replace([]);
      else mode = action;
    }));
  }
};
