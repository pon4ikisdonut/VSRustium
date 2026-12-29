// Sent on stdin to "node - file [path-json ...]". Using -e would pass the
// driver to child test processes and prevent tests from running.
'use strict';
const { run } = require('node:test');
const { realpathSync } = require('node:fs');
const path = require('node:path');
const { fileURLToPath } = require('node:url');
const [file, ...names] = process.argv.slice(2);
const root = realpathSync('.');
const entry = realpathSync(file);
const relative = value => path.relative(root, value).split(path.sep).join('/');
const [major, minor] = process.versions.node.split('.').map(Number);

if (major < 22 || (major === 22 && minor < 18)) {
    throw new Error('node:test in Test Explorer requires Node.js 22.18 or later.');
}
if (/\.[mc]?ts$/.test(file) && !process.features.typescript) {
    throw new Error('Use a Node.js version with built-in TypeScript stripping enabled.');
}
if (relative(entry) !== file || file.startsWith('../') || path.isAbsolute(file)) {
    throw new Error('The test file moved outside the selected workspace. Discover again.');
}

function position(file, line) {
    if (!file || !Number.isInteger(line) || line < 1) return;
    const name = relative(file);
    if (!name.startsWith('../') && !path.isAbsolute(name)) return { path: name, line };
}

function failurePosition(stack) {
    for (const frame of String(stack).split('\n')) {
        const match = /^\s*at (?:.*? \()?((?:file:\/\/|\/|[A-Za-z]:[\\/]).+):(\d+):\d+\)?$/.exec(frame);
        if (!match) continue;
        try {
            const file = match[1].startsWith('file:') ? fileURLToPath(match[1]) : match[1];
            const result = position(file, Number(match[2]));
            if (result) return result;
        } catch { /* A stack frame can contain an invalid URL. */ }
    }
}

const options = { files: [entry] };
const fileRun = names[0] === '--vsr-file';
if (fileRun) {
    names.shift();
    const expectedRoot = names.shift();
    const revision = names.shift();
    const { lstatSync, readFileSync } = require('node:fs');
    const { createHash } = require('node:crypto');
    const stat = lstatSync(entry);
    if (!names.length || root !== expectedRoot || !stat.isFile() || stat.size > 1024 * 1024
        || createHash('sha256').update(readFileSync(entry)).digest('hex') !== revision) {
        throw new Error('Node test source changed. Discover again.');
    }
}
// Only the explicit local coverage action appends this function to stdin.
const collect = typeof configureCoverage === 'function' && configureCoverage(options, names);
if (names.length) {
    const literal = name => name.replace(/[.*+?^{}$()|[\]\\]/g, '\\$&');
    const allowed = new Set([file, entry]);
    options.testNamePatterns = names.map(encoded => {
        const parts = JSON.parse(encoded);
        if (!Array.isArray(parts) || !parts.length
            || parts.some(part => typeof part !== 'string' || !part.trim() || /[\x00-\x1f\x7f]/.test(part))) {
            throw new Error('Invalid Node test path. Discover again.');
        }
        let full = '';
        for (const part of parts) {
            full = full ? full + ' ' + part : part;
            allowed.add(part);
            allowed.add(full);
        }
        return new RegExp('^' + literal(full) + '$');
    });
    // The name pattern also matches a bare leaf in an unrelated dynamic
    // suite, or a whole suite with the requested name. Veto unselected
    // space-joined paths while permitting each real ancestor and bare name.
    const permitted = [...allowed].map(literal).join('|');
    if (Buffer.byteLength(permitted) > 12288) {
        throw new Error('Node test paths are too long. Select a smaller group.');
    }
    options.testSkipPatterns = [new RegExp('^(?!(?:' + permitted + ')$)[\\s\\S]* [\\s\\S]*$')];
}
const suites = [];
const stream = run(options);
if (collect) collect(stream);
let resultBytes = 0;
stream.on('data', ({type, data}) => {
    if (type === 'test:stdout' || type === 'test:stderr') {
        // Keep test output off the structured result channel.
        process.stderr.write(data.message);
        return;
    }
    if (type === 'test:start') {
        suites[data.nesting] = data.name;
        return;
    }
    if (type !== 'test:pass' && type !== 'test:fail') return;
    const skipped = data.skip !== undefined || data.todo !== undefined;
    const failed = type === 'test:fail' && !skipped;
    if (failed) process.exitCode = 1;
    const error = data.details?.error;
    if (error?.failureType === 'subtestsFailed') return;
    if (data.details?.type === 'suite' && !failed) return;
    // Node emits a synthetic file-level success when no filters matched.
    if (!failed && data.name === entry && data.line === 1 && data.column === 1) return;
    const record = {
        suite: suites.slice(0, data.nesting),
        name: data.name,
        status: skipped ? 'skipped' : failed ? 'failed' : 'passed',
        source: position(data.file, data.line),
    };
    if (failed) {
        const cause = error?.cause ?? error;
        const message = String(cause?.message ?? cause ?? 'Test failed').slice(0, 1024);
        record.failure = {message, source: failurePosition(cause?.stack)};
        if (cause?.stack) process.stderr.write(String(cause.stack).slice(0, 8192) + '\n');
    }
    const line = JSON.stringify(record) + '\n';
    if ((collect || fileRun) && (resultBytes += Buffer.byteLength(line)) > 4 * 1024 * 1024) {
        throw new Error('Node test results exceed 4 MiB. Select a smaller group.');
    }
    process.stdout.write(line);
});
