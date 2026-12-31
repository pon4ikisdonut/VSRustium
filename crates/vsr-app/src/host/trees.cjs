// Trusted providers retain their objects and command arguments here. The
// native workbench receives bounded plain text and snapshot-relative rows.
function installTrees(api) {
  const providers = new Map(), names = new Map();
  let version = 0, announced = -1, timer, visible;
  const text = (v, n = 256) => display(String(v ?? '').slice(0, n))
    .replace(/[\u0000-\u001f\u007f-\u009f\u2028-\u202e\u2066-\u2069]/gu, ' ').trim();
  const valid = id => typeof id === 'string' && id && display(id) === id &&
    Buffer.byteLength(id) <= 512 && !/[\s'"\\\p{C}]/u.test(id);

  api.TreeItemCollapsibleState = Object.freeze({None:0, Collapsed:1, Expanded:2});
  api.TreeItem = class {
    constructor(value, collapsibleState = 0) {
      if (value?.scheme) this.resourceUri = value;
      else this.label = value;
      this.collapsibleState = collapsibleState;
    }
  };
  api.EventEmitter = class {
    constructor() {
      const events = channel();
      this.event = events.subscribe;
      this.fire = events.fire;
      this.dispose = events.clear;
    }
  };

  function catalog() {
    announced = version;
    const items = [...providers.values()].map(({id, serial, revision}) =>
      ({id, serial, revision, title:names.get(id) || id}));
    return {version, items};
  }
  function notifyChange() {
    if (announced < 0 || timer) return;
    timer = setTimeout(() => {
      timer = undefined;
      if (announced !== version) send(JSON.stringify({notice:catalog()}) + '\n');
    }, 80);
    timer.unref();
  }
  api.window.registerTreeDataProvider = (id, provider) => register(id, provider);
  api.window.createTreeView = (id, options) => {
    if (options?.canSelectMany || options?.showCollapseAll || options?.dragAndDropController ||
        options?.manageCheckboxStateManually)
      throw Error('Only basic single-selection tree views are supported');
    return register(id, options?.treeDataProvider,
      {selection:channel(), expand:channel(), collapse:channel()});
  };
  function register(id, provider, events) {
    if (!valid(id) || providers.has(id) || providers.size >= 12 ||
        typeof provider?.getChildren !== 'function' || typeof provider.getTreeItem !== 'function')
      throw Error('Invalid, duplicate or excess tree provider');
    const view = {id, provider, events, serial:++version, revision:version, generation:0,
      rows:[], expanded:new Map()};
    const subscription = provider.onDidChangeTreeData?.(() => {
      if (providers.get(id) !== view) return;
      view.rows = [];
      view.revision = ++version;
      notifyChange();
    });
    providers.set(id, view);
    notifyChange();
    const registration = new Disposable(() => {
      if (providers.get(id) !== view) return;
      providers.delete(id);
      if (visible === view) visible = undefined;
      ++version;
      view.rows = [];
      view.chosen = undefined;
      view.expanded.clear();
      if (events) for (const event of Object.values(events)) event.clear();
      notifyChange();
      subscription?.dispose();
    });
    if (!events) return registration;
    return {
      get selection() { return selection(view); },
      onDidChangeSelection:events.selection.subscribe,
      onDidExpandElement:events.expand.subscribe,
      onDidCollapseElement:events.collapse.subscribe,
      dispose:() => registration.dispose()
    };
  }
  function selection(view) {
    return Object.freeze(view.chosen ? [view.chosen.element] : []);
  }
  function choose(view, row) {
    if (!view.events) return;
    const changed = view.chosen?.key !== row?.key;
    // Keep only the selected element across invalidation, never its command or arguments.
    view.chosen = row && {key:row.key, element:row.element};
    if (changed) view.events.selection.fire({selection:selection(view)});
  }
  function current(input) {
    const view = providers.get(input.id);
    if (!view || view.serial !== input.serial || view.revision !== input.revision)
      throw Error('Extension view changed. Refresh the view.');
    return view;
  }
  function selected(input) {
    const view = current(input), row = view.rows[input.index];
    if (!Number.isSafeInteger(input.index) || !row || view.generation !== input.generation)
      throw Error('Tree item expired. Refresh the view.');
    return row;
  }

  function describe(item, row) {
    if (!item || typeof item !== 'object') throw Error('Expected a TreeItem from getTreeItem');
    const label = text(item.label?.label ?? item.label ?? path.basename(item.resourceUri?.fsPath || ''));
    const state = item.collapsibleState ?? 0;
    if (!label || ![0, 1, 2].includes(state)) throw Error('Invalid tree item label or state');
    const description = item.description === true && item.resourceUri?.fsPath
      ? path.dirname(item.resourceUri.fsPath) : item.description;
    const data = {label, state, depth:row.depth,
      description:typeof description === 'string' ? text(description) : '',
      tooltip:text(item.tooltip?.value ?? item.tooltip, 1024)};
    const cmd = item.command;
    if (cmd) {
      const id = cmd.command, args = cmd.arguments ?? [];
      if (valid(id) && commands.has(id) && Array.isArray(args) && args.length <= 16) {
        row.binding = commands.get(id);
        row.args = args.slice();
        data.command = {id, title:text(cmd.title) || id, count:args.length};
      } else data.unavailable = true;
    }
    return data;
  }

  async function read(input) {
    const view = current(input), ids = new Set();
    // Only one tree is visible. Retain expansion keys, not a second set
    // of extension objects and opaque command arguments when switching.
    if (input.action === 'refresh' && visible !== view) {
      if (visible) {
        visible.rows = [];
        choose(visible, undefined);
        current(input);
      }
      visible = view;
    }
    let rows = [], budget = 1024 * 1024;
    function keep(row) {
      if (ids.has(row.key)) throw Error('Duplicate tree item ID');
      ids.add(row.key);
      budget -= row.bytes;
      if (ids.size > 1024 || budget < 0) throw Error('Tree exceeds 1024 rows or 1 MiB');
    }
    async function visit(parent) {
      const children = await view.provider.getChildren(parent?.element) ?? [];
      current(input);
      if (!Array.isArray(children) || children.length > 512)
        throw Error('Expected at most 512 tree children');
      for (const [index, element] of children.entries()) {
        const depth = parent ? parent.depth + 1 : 0;
        if (depth >= 12 || element == null) throw Error('Invalid tree element or more than 12 levels');
        for (let p = parent; p; p = p.parent)
          if (element === p.element) throw Error('Cyclic tree');
        const item = await view.provider.getTreeItem(element);
        current(input);
        const row = {element, parent, depth};
        const data = row.data = describe(item, row);
        if (item.id !== undefined) {
          if (typeof item.id !== 'string' || !item.id || Buffer.byteLength(item.id) > 512)
            throw Error('Invalid tree item ID');
          row.key = 'id:' + JSON.stringify(item.id);
          row.stable = true;
        } else {
          row.key = (parent?.key || '') + '/' + JSON.stringify([index, data.label]);
        }
        if (data.state && view.expanded.has(row.key))
          data.state = view.expanded.get(row.key) ? 2 : 1;
        row.bytes = Buffer.byteLength(JSON.stringify(data));
        keep(row);
        rows.push(row);
        if (data.state === 2) await visit(row);
      }
    }
    if (input.action === 'refresh') {
      await visit();
    } else if (input.action === 'select') {
      if (!view.events) throw Error('This tree does not support selection');
      selected(input);
      rows = view.rows;
    } else if (input.action === 'toggle') {
      const before = selected(input);
      if (!before.data.state) throw Error('This item has no children');
      let end = input.index + 1;
      while (end < view.rows.length && view.rows[end].depth > before.depth) ++end;
      const state = before.data.state === 2 ? 1 : 2;
      const row = {...before, data:{...before.data, state}};
      rows = view.rows.slice(0, input.index);
      rows.push(row);
      const tail = view.rows.slice(end);
      rows.forEach(keep);
      tail.forEach(keep);
      if (state === 2) await visit(row);
      rows.push(...tail);
    } else throw Error('Unknown tree operation');
    current(input);
    view.rows = rows;
    view.expanded = new Map(rows.filter(r => r.data.state).map(r => [r.key, r.data.state === 2]));
    let selection;
    if (view.events) {
      // An index and a label alone cannot identify a replacement element.
      const old = view.chosen;
      if (input.action === 'select') selection = input.index;
      else if (old) {
        const index = rows.findIndex(r => r.key === old.key && (r.stable || r.element === old.element));
        if (index >= 0) selection = index;
      }
      choose(view, selection === undefined ? undefined : rows[selection]);
      if (input.action === 'toggle') {
        const row = rows[input.index];
        const event = row.data.state === 2 ? view.events.expand : view.events.collapse;
        event.fire({element:row.element});
      }
      current(input); // Listeners may synchronously invalidate or dispose the provider.
    }
    return {serial:view.serial, revision:view.revision, generation:++view.generation,
      selectable:!!view.events, selection, rows:rows.map(row => row.data)};
  }
  return {
    catalog, read,
    manifest(pkg) {
      for (const container of Object.values(pkg.contributes?.views || {})) {
        if (!Array.isArray(container)) continue;
        for (const view of container) {
          if (valid(view?.id) && typeof view.name === 'string') names.set(view.id, text(view.name));
        }
      }
    },
    execute(input) {
      const row = selected(input);
      if (!row.binding || row.data.command.id !== input.command ||
          row.binding !== commands.get(input.command) || input.count !== row.args.length)
        throw Error('Extension command changed. Refresh the view.');
      // Never use a workbench command or interpret a URL from an item.
      return row.binding(...row.args);
    }
  };
}
