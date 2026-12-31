// Only show statement start lines explicitly reported by the adapter.
// A summary count alone doesn't identify which lines were executed.
const coverageDetails = new WeakMap();
function installCoverage(api) {
  api.StatementCoverage = class {
    constructor(executed, location, branches = []) { Object.assign(this, {executed, location, branches}); }
  };
  api.DeclarationCoverage = class {
    constructor(name, executed, location) { Object.assign(this, {name, executed, location}); }
  };
  api.BranchCoverage = class {
    constructor(executed, location, label) { Object.assign(this, {executed, location, label}); }
  };
  api.FileCoverage = class {
    constructor(uri, statementCoverage, branchCoverage, declarationCoverage, includesTests) {
      Object.assign(this, {uri, statementCoverage, branchCoverage, declarationCoverage, includesTests});
    }
    static fromDetails(uri, details) {
      const statements = details.filter(d => !(d instanceof api.DeclarationCoverage || d instanceof api.BranchCoverage));
      const file = new this(uri, {covered:statements.filter(d => d.executed).length, total:statements.length});
      coverageDetails.set(file, details);
      return file;
    }
  };
}

async function readCoverage(files, profile, run, token) {
  const records = [];
  let remaining = 65536;
  for (const file of files) {
    if (token.isCancellationRequested) throw Error('Coverage cancelled');
    if (file.uri?.scheme !== 'file' || !path.isAbsolute(file.uri.fsPath))
      throw Error('Expected a local coverage file');
    checkTestPath(file.uri);
    const details = profile.loadDetailedCoverage
      ? await profile.loadDetailedCoverage(run, file, token) : coverageDetails.get(file);
    if (!Array.isArray(details)) throw Error('The adapter did not provide statement locations');
    const lines = [];
    for (const row of details) {
      if (--remaining < 0) throw Error('Coverage exceeds 65536 entries');
      if (row instanceof api.DeclarationCoverage || row instanceof api.BranchCoverage) continue;
      const line = (row.location?.start ?? row.location)?.line;
      if (!Number.isSafeInteger(line) || line < 0 ||
          !(typeof row.executed === 'boolean' || (Number.isSafeInteger(row.executed) && row.executed >= 0)))
        throw Error('Invalid statement coverage');
      lines.push([line + 1, !!row.executed]);
    }
    records.push({path:file.uri.fsPath, lines});
  }
  return records;
}

// The watcher may not have delivered a save yet. Check only the reviewed
// files sent by Rust, before calling any profile or discovery callback.
function verifyTestSources(input) {
  const fs = require('node:fs'), crypto = require('node:crypto');
  const root = calls.getStore()?.folders?.[0]?.uri.fsPath;
  if (!root || path.relative(root, fs.realpathSync.native(root)) || !fs.statSync(root).isDirectory())
    throw Error('Workspace changed. Reopen the folder.');
  if (input.action === 'discover' && input.generation == null) return;
  let budget = 32 * 1024 * 1024;
  for (const [name, digest] of Object.entries(input.sources)) {
    const file = path.resolve(root, name), rel = path.relative(root, file);
    checkTestPath({scheme:'file', fsPath:file});
    const fail = () => { throw Error('Test source changed. Discover again.'); };
    if (!rel || path.isAbsolute(rel) || rel === '..' || rel.startsWith('..' + path.sep) ||
        path.relative(file, fs.realpathSync.native(file))) fail();
    // Keep device and inode exact even on filesystems with 64-bit identifiers.
    const before = fs.lstatSync(file, {bigint:true});
    if (!before.isFile() || before.size > BigInt(Math.min(budget, 4 * 1024 * 1024))) fail();
    const {O_RDONLY, O_NOFOLLOW, O_NONBLOCK} = fs.constants;
    const flags = process.platform === 'win32' ? O_RDONLY : O_RDONLY | O_NOFOLLOW | O_NONBLOCK;
    const fd = fs.openSync(file, flags);
    try {
      // The digest can still match an unlinked file held open by this worker.
      const same = stat => stat.isFile() && stat.dev === before.dev && stat.ino === before.ino &&
        stat.size === before.size && stat.mtimeNs === before.mtimeNs;
      const current = () => same(fs.fstatSync(fd, {bigint:true})) &&
        same(fs.lstatSync(file, {bigint:true})) && !path.relative(file, fs.realpathSync.native(file));
      if (!current()) fail();
      const size = Number(before.size);
      budget -= size;
      const bytes = Buffer.alloc(size + 1);
      if (fs.readSync(fd, bytes, 0, bytes.length, 0) !== size ||
          crypto.createHash('sha256').update(bytes.subarray(0, size)).digest('hex') !== digest ||
          !current()) fail();
    } finally { fs.closeSync(fd); }
  }
}

async function runTests(controller, profile, catalog, input, source, token) {
  const selected = new Map(), parents = new Set();
  for (const ids of input.include) {
    const match = catalog.entries.get(JSON.stringify(ids));
    if (!match || selected.has(match.item)) throw Error('Unknown or duplicate test. Discover again.');
    if (!match.entry.profiles.includes(profile.serial)) throw Error('Test excluded by this profile.');
    let attached = controller;
    for (const key of ids) attached = (attached.items || attached.children).get(key);
    if (attached !== match.item || attached.children.size) throw Error('Test moved. Discover again.');
    const {ids:chain, labels, source:location} = match.entry;
    selected.set(match.item, {ids:chain, labels, source:location, status:'ready'});
    for (let p = match.item.parent; p; p = p.parent) parents.add(p);
  }
  if (!selected.size) throw Error('Empty test selection');
  const request = new api.TestRunRequest([...selected.keys()], [], profile);
  const files = [];
  let output = '', truncated = false, ended = false, failureBytes = 0;
  // The selected Map is private and ordered exactly like input.include.
  // A profile may reorder request.include, but it cannot change these slots.
  // Never send item paths, failure locations or coverage before final review.
  const running = new Set();
  let timer, sent = 0;
  function changed() {
    if (!input.stream || timer || sent >= 1024 || token.isCancellationRequested) return;
    timer = setTimeout(() => {
      timer = undefined;
      if (token.isCancellationRequested) return;
      const states = [...selected].map(([item, entry]) =>
        entry.status === 'ready' ? (running.has(item) ? 'r' : 'q') : entry.status[0]).join('');
      const progress = {seq:input.stream, serial:input.serial, generation:input.generation,
        profile:input.profile, states, output:display(output.slice(-512))};
      sent++;
      send(JSON.stringify({progress}) + '\n');
    }, 125);
  }
  const short = v => display(String(v).slice(0, 4096));
  function result(item, status, failure) {
    if (ended || parents.has(item)) return;
    const entry = selected.get(item);
    if (!entry || entry.status !== 'ready') throw Error('Unexpected or duplicate test result');
    changed();
    if (status === 'running') {
      running.add(item);
      return;
    }
    if (!status) return;
    entry.status = status;
    if (failure !== undefined) {
      const list = Array.isArray(failure) ? failure.slice(0, 8) : [failure];
      const message = short(list.map(m => {
        const value = short(m?.message?.value ?? m?.message ?? m ?? 'Failed');
        return m?.expectedOutput === undefined ? value :
          value + '\nExpected: ' + short(m.expectedOutput) + '\nActual: ' + short(m.actualOutput);
      }).join('\n'));
      const loc = list.find(m => m?.location)?.location;
      entry.failure = {message:message || 'Failed', source:source(loc?.uri, loc?.range)};
      failureBytes += Buffer.byteLength(JSON.stringify(entry.failure));
      if (failureBytes > 512 * 1024) throw Error('Test failures exceed 512 KiB');
    }
  }
  const task = {
    controller, request,
    create(name) {
      return task.run = {
        name, token, isPersisted:false,
        enqueued:item => result(item), started:item => result(item, 'running'),
        skipped:item => result(item, 'skipped'), passed:item => result(item, 'passed'),
        failed:(item, message) => result(item, 'failed', message ?? 'Test failed'),
        errored:(item, message) => result(item, 'failed', message ?? 'Test error'),
        appendOutput(value) {
          if (ended || truncated) return;
          const piece = String(value).slice(0, 131073);
          output += piece;
          changed();
          if (output.length > 131072) {
            truncated = true;
            output = output.slice(0, 131072) + '\nOutput truncated.\n';
          }
        },
        addCoverage(file) {
          if (ended || input.action !== 'coverage') return;
          if (files.length >= 128) throw Error('Coverage exceeds 128 files');
          files.push(file);
        },
        end() { ended = true; }
      };
    }
  };
  const context = calls.getStore();
  context.testTask = task;
  try {
    await profile.runHandler(request, token);
    if (token.isCancellationRequested) throw Error('Test run cancelled');
    if (!task.run || !ended) throw Error('The profile must finish its test run before returning');
    const response = {generation:catalog.generation, profile:profile.serial,
      items:[...selected.values()], output:display(output)};
    if (input.action === 'coverage') {
      try { response.coverage = await readCoverage(files, profile, task.run, token); }
      catch (error) { response.coverageError = short(error); }
    }
    return response;
  } finally {
    ended = true;
    clearTimeout(timer);
    delete context.testTask;
  }
}
