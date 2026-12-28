// Appended to driver.cjs for one reviewed entry file. The runner's own
// coverage event supplies the line counts. Never estimate them from V8 ranges.
function configureCoverage(options, names) {
    const { createHash } = require('node:crypto');
    const { lstatSync, readFileSync } = require('node:fs');
    const { stripTypeScriptTypes } = require('node:module');
    const expectedRoot = names.shift();
    const revision = names.shift();
    const started = Date.now();
    if (root !== expectedRoot || !names.length || !/^[a-f0-9]{64}$/.test(revision)) {
        throw new Error('Invalid Node coverage selection. Discover again.');
    }
    if (!process.features.inspector) {
        throw new Error('This Node.js build does not support test coverage.');
    }

    function readSource(filename, limit) {
        const name = relative(filename);
        if (!name || name === '..' || name.startsWith('../') || path.isAbsolute(name)
            || /[\x00-\x1f\x7f]/.test(name) || (process.platform === 'win32' && name.includes(':'))
            || path.resolve(root, name) !== filename || realpathSync(filename) !== filename) {
            throw new Error('Node coverage requires local saved files inside the active folder.');
        }
        const stat = lstatSync(filename);
        if (!stat.isFile() || stat.size > limit || stat.mtimeMs >= started + 1) {
            throw new Error('A Node source changed during the run or exceeds the source limit.');
        }
        const bytes = readFileSync(filename);
        if (bytes.length !== stat.size) throw new Error('A Node source changed during the run.');
        return bytes;
    }

    // Type stripping must preserve source offsets. Node counts UTF-16 code
    // units, including CRLF. Transforms and source maps need a different mapper.
    function sourceLines(filename, bytes) {
        const text = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes);
        if (!/\.[mc]?[jt]s$/.test(filename) || /[\u2028\u2029]|\r(?!\n)/.test(text)
            || /\/\/[#@]\s*source(?:Mapping)?URL\s*=|\/\*[#@]\s*source(?:Mapping)?URL\s*=/.test(text)) {
            throw new Error('Node coverage requires original JS or TS sources without source maps.');
        }
        const rows = text.split('\n');
        if (/\.[mc]?ts$/.test(filename)) {
            if (process.features.typescript !== 'strip' || typeof stripTypeScriptTypes !== 'function') {
                throw new Error('TypeScript coverage requires built-in Node.js strip-only mode.');
            }
            const stripped = stripTypeScriptTypes(text, { mode: 'strip' }).split('\n');
            if (rows.length !== stripped.length || rows.some((r, i) => r.length !== stripped[i].length)) {
                throw new Error('TypeScript offsets changed during stripping. Coverage is unavailable.');
            }
        }
        return rows.length - Number(rows.at(-1) === '');
    }

    const input = readSource(entry, 1024 * 1024);
    if (createHash('sha256').update(input).digest('hex') !== revision) {
        throw new Error('Node test source changed. Discover again.');
    }
    sourceLines(entry, input);
    options.coverage = true;

    function toLcov(summary) {
        if (!summary || summary.workingDirectory !== root || !Array.isArray(summary.files)) {
            throw new Error('Node.js did not provide a usable node:test coverage event.');
        }
        if (!summary.files.length) {
            throw new Error('Node.js reported no application modules. Test files may be excluded.');
        }
        const seen = new Set();
        let lines = 0;
        let bytes = 0;
        let text = '';
        for (const source of summary.files) {
            if (seen.has(source.path) || seen.size >= 8192 || !Array.isArray(source.lines)
                || (lines += source.lines.length) > 500000) {
                throw new Error('Duplicate, missing or oversized Node line coverage.');
            }
            seen.add(source.path);
            const actual = sourceLines(source.path, readSource(source.path, 16 * 1024 * 1024));
            if (source.lines.length !== actual || source.totalLineCount !== actual
                || !Number.isSafeInteger(source.coveredLineCount)) {
                throw new Error('Node coverage lines do not match the saved source.');
            }
            const records = ['SF:' + relative(source.path)];
            for (let i = 0; i < actual; i++) {
                const { line, count } = source.lines[i];
                if (line !== i + 1 || !Number.isSafeInteger(count) || count < 0) {
                    throw new Error('Node returned invalid line numbers or execution counts.');
                }
                records.push('DA:' + line + ',' + count);
            }
            records.push('LF:' + actual, 'LH:' + source.coveredLineCount, 'end_of_record');
            const block = records.join('\n') + '\n';
            if ((bytes += Buffer.byteLength(block)) > 16 * 1024 * 1024) {
                throw new Error('Node LCOV report exceeds 16 MiB.');
            }
            text += block;
        }
        return text;
    }

    return stream => {
        let summary;
        let events = 0;
        stream.on('data', ({ type, data }) => {
            if (type === 'test:coverage') {
                summary = data.summary;
                events++;
            }
        });
        stream.on('end', () => {
            process.stdout.write('\nVSR-LCOV\n');
            try {
                if (events !== 1) throw new Error('Expected one native node:test coverage event.');
                process.stdout.write(toLcov(summary));
            } catch (error) {
                // Coverage failure must not erase valid test results or diagnostics.
                process.stdout.write('VSR-ERROR:' + JSON.stringify(String(error.message).slice(0, 512)));
            }
            process.stdout.write('\nVSR-END\n');
        });
    };
}
