// A small real adapter for a saved plain-text arithmetic exercise. No npm,
// child processes, generated files or network connections are needed.
const v = require('vscode');
const assert = require('node:assert/strict');
const fs = require('node:fs');

exports.activate = ({subscriptions}) => {
  const controller = v.tests.createTestController('fixture.math', 'Fixture');
  subscriptions.push(controller);
  const uri = v.Uri.joinPath(v.workspace.workspaceFolders[0].uri, 'задачи maths.txt');
  const flag = name => fs.existsSync(uri.fsPath + '.' + name);
  const scoped = flag('scoped');
  function verifyFolder() {
    if (!scoped) return;
    assert.equal(v.window.activeTextEditor, undefined);
    assert.equal(v.workspace.workspaceFolders.length, 1);
    assert.equal(v.workspace.workspaceFolders[0].uri.fsPath, process.cwd());
    assert.equal(require('node:path').dirname(uri.fsPath), process.cwd());
  }
  verifyFolder();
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
    const item = controller.createTestItem(id, title, id === 'x' ? undefined : uri);
    if (id === 'x') item.tags = [new v.TestTag('quick')];
    item.range = new v.Range(line, 0, line, 1);
    return item;
  }

  controller.refreshHandler = async token => {
    verifyFolder();
    assert.equal(v.window.activeTextEditor, undefined);
    assert.equal(token.isCancellationRequested, false);
    if (mode === 'cancelRefresh') return pause(token);
    if (mode === 'stale') mode = undefined;
    assert.equal(rows().length, 5);
    ++refreshes;
    if (mode === 'swapRefresh') {
      mode = undefined;
      const original = controller.refreshHandler;
      controller.refreshHandler = t => original(t);
    } else if (mode === 'swapResolver') {
      mode = undefined;
      const original = controller.resolveHandler, swappedAt = refreshes;
      controller.resolveHandler = (...args) => {
        if (refreshes === swappedAt) observed = 'unreviewed resolver';
        return original(...args);
      };
    }
    const first = controller.createTestItem('a/b', 'Arithmetic', uri);
    first.tags = [new v.TestTag('math')];
    first.children.replace([
      test('x', 'Pass ' + (flag('vary') ? refreshes : 1), 1),
      test('y', 'Fail', 2), test('z', 'Skip', 3)
    ]);
    const other = controller.createTestItem('a', 'Again', uri);
    other.canResolveChildren = true;
    const empty = controller.createTestItem('empty', 'Lazy group without children');
    empty.canResolveChildren = true;
    if (scoped && flag('escape')) {
      const outside = controller.createTestItem('outside', 'Outside', v.Uri.joinPath(uri, '..', '..'));
      outside.children.add(test('inside', 'Local child', 1));
      controller.items.replace([outside]);
      return;
    }
    if (scoped && flag('missing')) {
      controller.items.replace([test('x', 'No file', 1)]);
      return;
    }
    controller.items.replace([first, other, empty]);
  };
  controller.resolveHandler = async item => {
    if (!item || item.id === 'empty') return;
    item.children.add(test('b/x', 'Sibling', 4));
    item.children.add(test('x', 'Repeated', 4));
  };

  const details = new WeakMap();
  // The integration test releases each step only after seeing the previous
  // snapshot. Cancellation also releases the gate without a fixed sleep.
  async function gate(step, token) {
    const file = uri.fsPath + '.continue-' + step;
    while (!fs.existsSync(file) && !token.isCancellationRequested) {
      await new Promise(resolve => setTimeout(resolve, 10));
    }
  }
  async function runProfile(request, token) {
    verifyFolder();
    assert.equal(v.window.activeTextEditor, undefined);
    assert.equal(request.continuous, false);
    assert.equal(token.isCancellationRequested, false);
    assert.ok(request.include.length);
    if (request.profile.tag?.id === 'quick') {
      assert.ok(request.include.every(item => item.id === 'x' && !item.children.size));
    }
    if (request.profile.tag?.id === 'math') {
      assert.ok(request.include.every(item => item.parent.id === 'a/b'));
    }
    if (mode === 'hang') return new Promise(() => {});
    if (mode === 'throw') throw Error('Fixture profile error');
    if (mode === 'stale') throw Error('Stale handler was called');
    if (mode === 'renameDuringRun') {
      mode = undefined;
      request.include[0].label += ' updated';
    }
    const run = controller.createTestRun(request);
    const text = rows(), visited = new Set();
    const stream = mode === 'stream' || (scoped && flag('stream'));
    if (stream) mode = undefined;
    let step = 0;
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
        if (stream && ++step > 1) {
          await gate(step, token);
          if (token.isCancellationRequested) {
            verifyFolder();
            run.appendOutput('late output');
            run.failed(item, new v.TestMessage('late failure'));
            return;
          }
        }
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
  const quick = () => controller.createRunProfile('Fast', v.TestRunProfileKind.Run, runProfile,
    false, new v.TestTag('quick'));
  let fast = quick();
  controller.createRunProfile('Suite', v.TestRunProfileKind.Run, runProfile, false, new v.TestTag('math'));
  controller.createRunProfile('Check', v.TestRunProfileKind.Run, runProfile, true);
  const profile = controller.createRunProfile('Lines', v.TestRunProfileKind.Coverage, runProfile, true);
  profile.loadDetailedCoverage = async (run, file, token) => {
    verifyFolder();
    assert.equal(run.token, token);
    if (mode === 'cancelDetails') await pause(token);
    return details.get(file);
  };
  const focused = controller.createRunProfile('Focus', v.TestRunProfileKind.Coverage, runProfile,
    false, new v.TestTag('quick'));
  focused.loadDetailedCoverage = profile.loadDetailedCoverage;
  subscriptions.push(v.commands.registerCommand('fixture.relocate', () => {
    controller.items.get('a/b').children.get('x').range = new v.Range(2, 0, 2, 1);
    mode = 'stale';
  }));
  subscriptions.push(v.commands.registerCommand('fixture.relabel', () => {
    controller.items.get('a/b').label = 'Changed suite';
    mode = 'stale';
  }));
  subscriptions.push(v.commands.registerCommand('fixture.retag', () => {
    controller.items.get('a/b').tags = [];
  }));
  subscriptions.push(v.commands.registerCommand('fixture.replace', () => {
    fast.dispose();
    fast = quick();
  }));
  for (const action of ['throw', 'hang', 'dispose', 'change', 'stream', 'cancelRefresh', 'cancelRun',
                        'cancelDetails', 'renameDuringRun', 'swapRefresh', 'swapResolver']) {
    subscriptions.push(v.commands.registerCommand('fixture.' + action, () => {
      if (action === 'dispose') controller.dispose();
      else if (action === 'change') controller.items.replace([]);
      else mode = action;
    }));
  }
};
