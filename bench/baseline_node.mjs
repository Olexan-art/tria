// Node.js 22 baseline для порівняння з TRIA (fetch + app_board)
import http from 'node:http';
import fs from 'node:fs';

const mode = process.argv[2];

if (mode === 'app_board') {
  const ops = parseInt(process.argv[3] || '100000', 10);
  const maxItems = 2048;
  const t0 = process.hrtime.bigint();
  const board = new Map();
  let rejected = 0;

  for (let i = 0; i < ops; i++) {
    const key = `task_${i % 500}`;
    const author = i % 2 === 0 ? 'phone' : 'laptop';
    const text = i % 17 === 0 ? '' : `Повідомлення #${i} від ${author}`;
    if (!text) {
      rejected++;
      continue;
    }
    if (!board.has(key) && board.size >= maxItems) {
      rejected++;
      continue;
    }
    const ts = 1767280000000 + Math.floor(i / 2);
    const old = board.get(key);
    if (!old || ts > old.ts || (ts === old.ts && (author > old.author || (author === old.author && text > old.text)))) {
      board.set(key, { ts, author, text });
    }
  }
  const elapsedUs = Number((process.hrtime.bigint() - t0) / 1000n);
  console.log(`NODE_APP ops=${ops} active=${board.size} rejected=${rejected} elapsed_us=${elapsedUs}`);
} else if (mode === 'fetch') {
  const endpoints = process.argv[3].split(',');
  const cachePath = process.argv[4];
  const iters = parseInt(process.argv[5] || '200', 10);

  function httpGet(ep) {
    const [host, port] = ep.split(':');
    return new Promise((resolve, reject) => {
      const req = http.get({ host, port: Number(port), path: '/bulletin', timeout: 150 }, (res) => {
        let data = '';
        res.on('data', (c) => (data += c));
        res.on('end', () => resolve({ code: res.statusCode, sig: !!res.headers['x-tria-sig'], body: data }));
      });
      req.on('error', reject);
      req.on('timeout', () => { req.destroy(); reject(new Error('timeout')); });
    });
  }

  const t0 = process.hrtime.bigint();
  let ok = 0;
  for (let i = 0; i < iters; i++) {
    let done = false;
    for (const ep of endpoints) {
      try {
        const r = await httpGet(ep);
        if (r.code === 200 && r.sig) {
          fs.writeFileSync(cachePath, r.body);
          ok++;
          done = true;
          break;
        }
      } catch {}
    }
    if (!done && fs.existsSync(cachePath)) {
      fs.readFileSync(cachePath, 'utf8');
      ok++;
    }
  }
  const totalUs = Number((process.hrtime.bigint() - t0) / 1000n);
  console.log(`NODE_FETCH ok=${ok}/${iters} total_us=${totalUs} avg_us=${Math.floor(totalUs / iters)}`);
}
