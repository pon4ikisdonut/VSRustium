// Only this fixed loader is passed on the command line. The first record
// comes from the embedded Rust bridge, never from a project or an extension.
// Split only at LF bytes. Node readline can treat Unicode line separators
// inside JSON string values (e.g. source text) as new requests.
async function* records() {
  let parts = [], bytes = 0;
  for await (const chunk of process.stdin) {
    let offset = 0;
    while (offset < chunk.length) {
      const end = chunk.indexOf(10, offset);
      const part = chunk.subarray(offset, end < 0 ? chunk.length : end);
      bytes += part.length;
      if (bytes > 16 * 1024 * 1024) throw Error('Host request exceeds 16 MiB');
      parts.push(part);
      if (end < 0) break;
      const line = Buffer.concat(parts, bytes).toString('utf8');
      parts = [];
      bytes = 0;
      yield line;
      offset = end + 1;
    }
  }
  if (bytes) throw Error('Incomplete host request');
}
(async () => {
  // A single pipe read can contain both the script and the first request.
  const lines = records();
  const source = JSON.parse((await lines.next()).value);
  if (typeof source !== 'string' || Buffer.byteLength(source) > 524288) throw Error('Invalid host bridge');
  const start = require('node:vm').compileFunction(source, ['require', 'requests'], {
    filename:'vsrustium-extension-host.cjs'
  });
  await start(require, lines);
})().catch(() => process.exit(1));
