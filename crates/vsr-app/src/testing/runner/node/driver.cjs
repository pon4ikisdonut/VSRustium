// Sent on stdin to "node - file [name ...]". Using -e would pass the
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
if (names.length) {
    options.testNamePatterns = names.map(name =>
        new RegExp('^' + name.replace(/[.*+?^${()|[\]\\]/g, '\\$&') + '$'));
}
const suites = [];
const stream = run(options);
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
    process.stdout.write(JSON.stringify(record) + '\n');
});
