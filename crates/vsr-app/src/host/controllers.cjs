// One host owns the controllers. Listing registrations must never call a
// refresh, resolve or run handler. Discovery is a separate, trusted action.
function testCancellation() {
  let requested = false, closed = false;
  const event = channel();
  const token = Object.freeze({
    get isCancellationRequested() { return requested; },
    onCancellationRequested(listener, receiver, disposables) {
      // The control record arrives outside the adapter's async call context.
      const context = calls.getStore();
      const invoke = () => calls.run(context, () => listener.call(receiver));
      if (!requested && !closed) return event.subscribe(invoke, undefined, disposables);
      if (requested) {
        const late = channel();
        const handle = late.subscribe(invoke, undefined, disposables);
        queueMicrotask(() => { late.fire(); late.clear(); });
        return handle;
      }
      const handle = new Disposable(() => {});
      disposables?.push(handle);
      return handle;
    }
  });
  return {
    token,
    cancel() {
      if (closed || requested) return;
      requested = true;
      event.fire();
      event.clear();
    },
    close() { closed = true; event.clear(); }
  };
}

// A multi-root test process receives one folder from its first activation.
// This guards against accidental scope changes, not malicious Node code.
let testFolder;
function verifyTestFolder(request) {
  if (!testFolder && !request.testFolder && !request.test?.scoped) return;
  const fs = require('node:fs');
  const root = request.folders?.[0]?.[0];
  if (!root || request.folders.length !== 1 || request.doc || request.command || request.tree ||
      (testFolder ? !request.test?.scoped || root !== testFolder.root :
        !request.testFolder || !request.activateOnly || !request.entry) ||
      path.relative(root, process.cwd()) || path.relative(root, fs.realpathSync.native(root)))
    throw Error('Expected only the approved test folder. Reload the adapter.');
  const id = name => {
    const stat = fs.statSync(name, {bigint:true});
    return [stat.dev, stat.ino].join('/');
  };
  const stamp = id(root);
  if (stamp !== id('.') || (testFolder && stamp !== testFolder.stamp))
    throw Error('Test folder changed. Reload the adapter.');
  testFolder = {root, stamp};
}

function checkTestPath(uri, checked) {
  if (!testFolder) return;
  const file = uri?.fsPath;
  if (uri?.scheme !== 'file' || typeof file !== 'string' || file.length > 4096 || !path.isAbsolute(file) ||
      file.split(/[\\/]/).includes('..') || /^[\\/]{2}/.test(file) ||
      (process.platform === 'win32' && (!/^[a-z]:[\\/]/i.test(file) || file.slice(2).includes(':'))))
    throw Error('Each test needs a local file in the approved folder, directly or through its parent.');
  if (checked?.has(file)) return;
  const rel = path.relative(testFolder.root, file), parts = rel.split(path.sep);
  if (path.isAbsolute(rel) || parts[0] === '..' || parts.length > 64)
    throw Error('Test path outside the approved folder or through a link.');
  // Reject junctions and symlinks before following any intermediate path.
  const fs = require('node:fs');
  let current = testFolder.root;
  for (const part of parts) {
    current = path.join(current, part);
    if (fs.lstatSync(current).isSymbolicLink())
      throw Error('Links are not supported in folder tests.');
  }
  if (path.relative(file, fs.realpathSync.native(file)))
    throw Error('Test path changed. Discover again.');
  checked?.add(file);
}

function installTesting(api) {
  const controllers = new Map(), owner = new WeakMap();
  let sequence = 0;
  const Kind = {Run:1, Debug:2, Coverage:3};
  function text(value) {
    if (typeof value !== 'string' || !value.trim() || display(value) !== value ||
        /[\u0000-\u001f\u007f-\u009f]/u.test(value) || Buffer.byteLength(value) > 512)
      throw Error('Expected a single-line test ID or label (1–512 bytes)');
    return value;
  }
  function source(uri, range, checked) {
    if (!uri) return;
    checkTestPath(uri, checked);
    if (uri.scheme !== 'file' || !path.isAbsolute(uri.fsPath))
      throw Error('Tests require local file URIs');
    return {path:uri.fsPath, line:(range?.start?.line ?? 0) + 1};
  }
  // The adapter can use columns or the end of the range to select a test,
  // even though the Explorer only displays the starting line.
  function coordinates(range) {
    if (range == null) return [];
    const values = [range.start?.line, range.start?.character, range.end?.line, range.end?.character];
    if (values.some(n => n !== undefined && (!Number.isSafeInteger(n) || n < 0)))
      throw Error('Invalid test range');
    return values;
  }
  function createTestController(id, label) {
    text(id);
    if (controllers.has(id) || controllers.size >= 16) throw Error('Duplicate or excess test controller');
    const profiles = new Set(), serial = ++sequence;
    let catalog;
    function collection(parent) {
      const values = new Map();
      function check(item) {
        const meta = owner.get(item);
        if (!meta || meta.serial !== serial || (meta.collection && meta.collection !== list))
          throw Error('Test item belongs to another collection');
        for (let p = parent; p; p = p.parent) {
          if (p === item) throw Error('Cyclic test tree');
        }
      }
      function attach(item) {
        values.set(item.id, item);
        Object.assign(owner.get(item), {parent, collection:list});
        catalog = undefined;
      }
      const list = {
        get size() { return values.size; },
        get:key => values.get(key),
        forEach:(fn, receiver) => values.forEach((item, key) => fn.call(receiver, item, key, list)),
        [Symbol.iterator]:() => values.entries(),
        add(item) {
          check(item);
          if (values.get(item.id) === item) return;
          if (values.has(item.id) || values.size >= 2048) throw Error('Duplicate or excess test item');
          attach(item);
        },
        delete(key) {
          const old = values.get(key);
          if (!old) return;
          values.delete(key);
          Object.assign(owner.get(old), {parent:undefined, collection:undefined});
          catalog = undefined;
        },
        replace(items) {
          if (!Array.isArray(items) || items.length > 2048) throw Error('Expected at most 2048 test items');
          const seen = new Set();
          for (const item of items) {
            check(item);
            if (seen.has(item.id)) throw Error('Duplicate test ID');
            seen.add(item.id);
          }
          for (const key of values.keys()) list.delete(key);
          items.forEach(attach);
        }
      };
      return list;
    }
    const ctrl = {
      id, label:text(label), items:collection(),
      createTestItem(key, title, uri) {
        const meta = {serial};
        const item = {label:text(title), tags:[], busy:false, canResolveChildren:false};
        Object.defineProperties(item, {
          id:{value:text(key)}, uri:{value:uri}, parent:{get:() => meta.parent},
          children:{value:collection(item)}
        });
        owner.set(item, meta);
        return item;
      },
      createRunProfile(name, kind, runHandler, isDefault = false, tag) {
        if (typeof runHandler !== 'function' || profiles.size >= 32) throw Error('Invalid test profile');
        const profile = {label:text(name), kind, runHandler, isDefault, tag,
          dispose:() => profiles.delete(profile)};
        Object.defineProperty(profile, 'serial', {value:++sequence});
        profiles.add(profile);
        return profile;
      },
      createTestRun(request, name) {
        const task = calls.getStore()?.testTask;
        if (task?.controller !== ctrl || task.request !== request || task.run)
          throw Error('Expected one test run for the current request');
        return task.create(name);
      },
      dispose() {
        if (controllers.get(id)?.serial === serial) controllers.delete(id);
        profiles.clear();
        catalog = undefined;
      }
    };
    function registrations() {
      return [...profiles].filter(p => p.kind === Kind.Run || p.kind === Kind.Coverage)
        .map(p => ({serial:p.serial, label:text(p.label), coverage:p.kind === Kind.Coverage,
          isDefault:!!p.isDefault, tag:p.tag == null ? undefined : text(p.tag.id)}));
    }
    // A suite's tag also enables its descendants. Cache each ancestor once
    // per check, without carrying cached tags across extension callbacks.
    function eligibility(registered) {
      const cache = new Map();
      return function eligible(item) {
        if (cache.has(item)) return cache.get(item);
        const inherited = item.parent ? eligible(item.parent) : [];
        if (!Array.isArray(item.tags) || item.tags.length > 32) throw Error('Expected at most 32 test tags');
        const tags = new Set(item.tags.map(tag => text(tag.id)));
        const ids = registered.filter(p => !p.tag || tags.has(p.tag) || inherited.includes(p.serial))
          .map(p => p.serial);
        cache.set(item, ids);
        return ids;
      };
    }
    function verifyProfiles(current) {
      if (JSON.stringify(registrations()) !== JSON.stringify(current.registered))
        throw Error('Tests or profiles changed. Discover again.');
      for (const [profile, handler, details] of current.handlers) {
        if (handler !== profile.runHandler || details !== profile.loadDetailedCoverage)
          throw Error('Test handler changed. Discover again.');
      }
    }
    function verifyCatalog(current) {
      if (catalog !== current) throw Error('Tests changed. Discover again.');
      verifyProfiles(current);
      const eligible = eligibility(current.registered);
      const verified = new Set();
      for (const {entry, item, range} of current.entries.values()) {
        // Replay the bounded discovery path. A leaf may inherit the URI
        // from any suite, and labels and ranges can change in place.
        let items = ctrl.items, node, uri;
        for (let i = 0; i < entry.ids.length; ++i) {
          node = items.get(entry.ids[i]);
          if (!node || node.label !== entry.labels[i])
            throw Error('Test tree or labels changed. Discover again.');
          if (node.uri) checkTestPath(node.uri, verified);
          uri = node.uri || uri;
          items = node.children;
        }
        if (node !== item || item.children.size || item.canResolveChildren)
          throw Error('Test tree changed. Discover again.');
        const location = source(uri, item.range, verified), actual = coordinates(item.range);
        if (location?.path !== entry.source?.path || location?.line !== entry.source?.line ||
            actual.length !== range.length || actual.some((value, i) => value !== range[i]))
          throw Error('Test location changed. Discover again.');
        const ids = eligible(item);
        if (ids.length !== entry.profiles.length || ids.some((id, i) => entry.profiles[i] !== id))
          throw Error('Test tags changed. Discover again.');
      }
    }
    async function discover(token, reviewed) {
      // Only a new explicit Discover may adopt a different callback. A
      // refresh or lazy resolver can change either handler while we await it.
      function checkHandlers() {
        if (reviewed && (ctrl.refreshHandler !== reviewed.refresh || ctrl.resolveHandler !== reviewed.resolve))
          throw Error('Discovery handler changed. Discover again.');
      }
      checkHandlers();
      catalog = undefined;
      if (ctrl.refreshHandler) await ctrl.refreshHandler(token);
      else await ctrl.resolveHandler?.(undefined, token);
      if (token.isCancellationRequested) throw Error('Discovery cancelled');
      let budget = 2 * 1024 * 1024;
      const entries = new Map(), visited = new Set(), registered = registrations();
      const eligible = eligibility(registered);
      async function visit(item, ids, labels, uri) {
        if (visited.has(item) || visited.size >= 4096 || ids.length >= 16)
          throw Error('Test tree exceeds 4096 nodes or 16 levels');
        visited.add(item);
        if (item.uri) checkTestPath(item.uri);
        if (item.canResolveChildren && !item.children.size && ctrl.resolveHandler) {
          checkHandlers();
          await ctrl.resolveHandler(item, token);
        }
        if (token.isCancellationRequested) throw Error('Discovery cancelled');
        if (item.error) throw Error(display(item.error.value ?? item.error));
        // An empty lazy suite is not an executable leaf after resolution.
        if (item.canResolveChildren && !item.children.size) return;
        ids = ids.concat(item.id);
        labels = labels.concat(text(item.label));
        uri = item.uri || uri;
        if (item.children.size) {
          for (const [,child] of item.children) await visit(child, ids, labels, uri);
        } else {
          if (testFolder && !uri) throw Error('A folder test is missing its file. Open this folder separately.');
          const entry = {ids, labels, source:source(uri, item.range), status:'ready',
            profiles:eligible(item)};
          const key = JSON.stringify(ids);
          budget -= Buffer.byteLength(JSON.stringify(entry));
          if (budget < 0 || entries.size >= 2048 || entries.has(key))
            throw Error('Duplicate test ID or discovery exceeds 2048 tests / 2 MiB');
          entries.set(key, {entry, item, range:coordinates(item.range)});
        }
      }
      for (const [,item] of ctrl.items) await visit(item, [], []);
      checkHandlers();
      const handlers = [...profiles].filter(p => p.kind === Kind.Run || p.kind === Kind.Coverage)
        .map(p => [p, p.runHandler, p.loadDetailedCoverage]);
      catalog = {generation:++sequence, entries, registered, handlers,
        refresh:ctrl.refreshHandler, resolve:ctrl.resolveHandler};
      verifyCatalog(catalog);
      return {generation:catalog.generation, items:[...entries.values()].map(v => v.entry)};
    }
    async function execute(input, token) {
      verifyTestSources(input);
      if (input.action === 'discover' && input.generation == null) return discover(token);
      if (!['discover', 'run', 'coverage'].includes(input.action)) throw Error('Unknown test operation');
      const current = catalog;
      if (!current || current.generation !== input.generation) throw Error('Tests changed. Discover again.');
      verifyCatalog(current);
      if (input.action === 'discover') {
        // A manual save permits a refresh of this exact controller. Rust
        // separately approves the refreshed catalog before requesting a run.
        const reply = await discover(token, current);
        verifyProfiles(current);
        for (const [key, {range}] of current.entries) {
          const next = catalog?.entries.get(key)?.range;
          if (!next || next.length !== range.length || range.some((n, i) => n !== next[i]))
            throw Error('Test range changed. Discover again.');
        }
        return reply;
      }
      const kind = input.action === 'coverage' ? Kind.Coverage : Kind.Run;
      const profile = [...profiles].find(p => p.serial === input.profile && p.kind === kind);
      if (!profile) throw Error('Test profile changed. Discover again.');
      const result = await runTests(ctrl, profile, current, input, source, token);
      verifyCatalog(current);
      return result;
    }
    controllers.set(id, {
      serial, execute,
      info:() => ({id, label:text(ctrl.label), serial, profiles:registrations()})
    });
    return ctrl;
  }
  Object.assign(api, {
    tests:{createTestController}, TestRunProfileKind:Kind,
    TestRunRequest:class {
      constructor(include, exclude, profile, continuous = false) {
        Object.assign(this, {include, exclude, profile, continuous});
      }
    },
    TestTag:class { constructor(id) { this.id = text(id); } },
    Location:class {
      constructor(uri, position) {
        this.uri = uri;
        this.range = position?.start ? position : new Range(position, position);
      }
    },
    TestMessage:class {
      constructor(message) { this.message = message; }
      static diff(message, expectedOutput, actualOutput) {
        return Object.assign(new this(message), {expectedOutput, actualOutput});
      }
    }
  });
  installCoverage(api);
  return {
    list:() => [...controllers.values()].map(c => c.info()),
    execute(input, token) {
      const controller = controllers.get(input.id);
      if (!controller || controller.serial !== input.serial) throw Error('Test controller changed');
      return controller.execute(input, token);
    }
  };
}
