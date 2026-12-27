// Local, dependency-free save bridge for docs/review/index.html.
// Binds loopback only. Run: node scripts/review_hub_server.mjs
import http from 'node:http';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { timingSafeEqual } from 'node:crypto';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const reviewDir = path.resolve(__dirname, '../docs/review');
const dataFile = path.join(reviewDir, 'review-data.js');
const defaultResultsFile = path.join(reviewDir, 'review-results.json');
const resultsFile = process.env.REVIEW_HUB_RESULTS_FILE ? path.resolve(process.env.REVIEW_HUB_RESULTS_FILE) : defaultResultsFile;
const port = 47321;
const host = '127.0.0.1';
const MAX_BODY = 512 * 1024;
const MAX_NOTE = 8000;
const CHOICES = new Set(['pending', 'approved', 'changes_requested']);
const ID_PATTERN = /^[A-Za-z0-9][A-Za-z0-9._-]{0,79}$/;
const TIMESTAMP_PATTERN = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z$/;

let apiKey;
try {
  const source = fs.readFileSync(dataFile, 'utf8');
  const keyMatch = source.match(/\bkey:\s*"([a-f0-9]{32})"/);
  const urlMatch = source.match(/http:\/\/127\.0\.0\.1:(\d+)\/api\/review-results/);
  if (!keyMatch || !urlMatch) throw new Error('missing API key or loopback URL in review-data.js');
  if (urlMatch[1] !== String(port)) throw new Error('review-data.js API URL port does not match the save bridge port');
  apiKey = keyMatch[1];
} catch (err) {
  console.error('[review-hub] Cannot read review configuration: ' + err.message);
  process.exit(1);
}

class HttpError extends Error {
  constructor(status, message) {
    super(message);
    this.status = status;
  }
}

function isObject(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function validateResult(body, allowNullUpdatedAt = false) {
  if (!isObject(body)) throw new HttpError(400, 'invalid_result: request body must be a JSON object');
  if (body.schemaVersion !== 1) throw new HttpError(400, 'invalid_result.schemaVersion: expected 1');
  if (!Number.isInteger(body.revision) || body.revision < 0) throw new HttpError(400, 'invalid_result.revision: expected a non-negative integer');
  if ((body.updatedAt !== null || !allowNullUpdatedAt) && (typeof body.updatedAt !== 'string' || Number.isNaN(Date.parse(body.updatedAt)))) throw new HttpError(400, 'invalid_result.updatedAt: expected an ISO timestamp');
  if (!isObject(body.batches)) throw new HttpError(400, 'invalid_result.batches: expected an object');

  const batches = {};
  const batchIds = Object.keys(body.batches);
  if (batchIds.length > 100) throw new HttpError(400, 'invalid_result.batches: too many batches');
  for (const batchId of batchIds) {
    const base = 'batches.' + batchId;
    if (!ID_PATTERN.test(batchId)) throw new HttpError(400, base + ': invalid batch id');
    const source = body.batches[batchId];
    if (!isObject(source)) throw new HttpError(400, base + ': expected an object');
    if (!CHOICES.has(source.decision)) throw new HttpError(400, base + '.decision: expected pending, approved, or changes_requested');
    if (typeof source.note !== 'string') throw new HttpError(400, base + '.note: expected a string');
    if (source.note.length > MAX_NOTE) throw new HttpError(400, base + '.note: exceeds ' + MAX_NOTE + ' characters');
    if (source.updatedAt !== null && (typeof source.updatedAt !== 'string' || Number.isNaN(Date.parse(source.updatedAt)))) {
      throw new HttpError(400, base + '.updatedAt: expected null or an ISO timestamp');
    }
    if (!isObject(source.items)) throw new HttpError(400, base + '.items: expected an object');
    const items = {};
    const itemIds = Object.keys(source.items);
    if (itemIds.length > 500) throw new HttpError(400, base + '.items: too many items');
    for (const itemId of itemIds) {
      const itemPath = base + '.items.' + itemId;
      if (!ID_PATTERN.test(itemId)) throw new HttpError(400, itemPath + ': invalid item id');
      const sourceItem = source.items[itemId];
      if (!isObject(sourceItem)) throw new HttpError(400, itemPath + ': expected an object');
      if (!CHOICES.has(sourceItem.decision)) throw new HttpError(400, itemPath + '.decision: expected pending, approved, or changes_requested');
      if (typeof sourceItem.note !== 'string') throw new HttpError(400, itemPath + '.note: expected a string');
      if (sourceItem.note.length > MAX_NOTE) throw new HttpError(400, itemPath + '.note: exceeds ' + MAX_NOTE + ' characters');
      items[itemId] = { decision: sourceItem.decision, note: sourceItem.note };
    }
    batches[batchId] = { decision: source.decision, note: source.note, updatedAt: source.updatedAt, items };
  }
  return batches;
}

function initialResult() {
  return { schemaVersion: 1, revision: 0, updatedAt: null, batches: {} };
}

function loadCurrent() {
  let text;
  try {
    text = fs.readFileSync(resultsFile, 'utf8');
  } catch (err) {
    if (err.code === 'ENOENT') return initialResult();
    throw new HttpError(500, 'results_read_failed: ' + err.message);
  }
  let parsed;
  try { parsed = JSON.parse(text); }
  catch (err) { throw new HttpError(500, 'results_file_invalid: review-results.json is not valid JSON; refusing to overwrite it'); }
  try {
    const batches = validateResult(parsed, true);
    if (!Number.isInteger(parsed.revision) || parsed.revision < 0) throw new Error('revision');
    return { schemaVersion: 1, revision: parsed.revision, updatedAt: parsed.updatedAt, batches };
  } catch (err) {
    throw new HttpError(500, 'results_file_invalid: ' + err.message + '; refusing to overwrite it');
  }
}

function writeAtomically(result) {
  const dir = path.dirname(resultsFile);
  fs.mkdirSync(dir, { recursive: true });
  const temp = path.join(dir, '.review-results.' + process.pid + '.' + Date.now() + '.tmp');
  const text = JSON.stringify(result, null, 2) + '\n';
  try {
    fs.writeFileSync(temp, text, { encoding: 'utf8', flag: 'wx' });
    fs.renameSync(temp, resultsFile);
  } catch (err) {
    try { fs.unlinkSync(temp); } catch (_) { /* temp may not exist */ }
    throw new HttpError(500, 'results_write_failed: ' + err.message);
  }
}

function ensureInitialStore() {
  if (fs.existsSync(resultsFile)) return;
  writeAtomically(initialResult());
}

function sendJson(res, status, payload) {
  const body = JSON.stringify(payload);
  res.writeHead(status, {
    'Content-Type': 'application/json; charset=utf-8',
    'Content-Length': Buffer.byteLength(body),
    'Cache-Control': 'no-store',
    'X-Content-Type-Options': 'nosniff'
  });
  res.end(body);
}

function allowedOrigin(origin) {
  return origin === 'null' || origin === 'http://127.0.0.1:' + port || origin === 'http://localhost:' + port;
}

function applyCors(req, res) {
  const origin = req.headers.origin;
  if (origin && allowedOrigin(origin)) {
    res.setHeader('Access-Control-Allow-Origin', origin);
    res.setHeader('Vary', 'Origin');
  }
  res.setHeader('Access-Control-Allow-Methods', 'GET, POST, OPTIONS');
  res.setHeader('Access-Control-Allow-Headers', 'Content-Type, Accept');
  res.setHeader('Access-Control-Max-Age', '600');
  if (req.headers['access-control-request-private-network'] === 'true') res.setHeader('Access-Control-Allow-Private-Network', 'true');
}

function isAllowedHost(req) {
  const hostHeader = String(req.headers.host || '').toLowerCase();
  return hostHeader === '127.0.0.1:' + port || hostHeader === 'localhost:' + port;
}

function keyMatches(reqUrl) {
  const provided = reqUrl.searchParams.get('key') || '';
  const a = Buffer.from(provided);
  const b = Buffer.from(apiKey);
  return a.length === b.length && timingSafeEqual(a, b);
}

function readBody(req) {
  return new Promise((resolve, reject) => {
    let size = 0;
    let done = false;
    const chunks = [];
    req.on('data', (chunk) => {
      if (done) return;
      size += chunk.length;
      if (size > MAX_BODY) {
        done = true;
        reject(new HttpError(413, 'request_body_too_large: exceeds ' + MAX_BODY + ' bytes'));
        return;
      }
      chunks.push(chunk);
    });
    req.on('end', () => {
      if (done) return;
      done = true;
      if (!chunks.length) { reject(new HttpError(400, 'invalid_json: request body is empty')); return; }
      try { resolve(JSON.parse(Buffer.concat(chunks).toString('utf8'))); }
      catch (err) { reject(new HttpError(400, 'invalid_json: ' + err.message)); }
    });
    req.on('error', (err) => { if (!done) { done = true; reject(err); } });
  });
}

let saving = false;
let pending = Promise.resolve();

async function handle(req, res) {
  applyCors(req, res);
  if (!isAllowedHost(req)) {
    sendJson(res, 403, { ok: false, error: 'host_not_allowed: use 127.0.0.1:' + port });
    return;
  }
  const origin = req.headers.origin;
  if (origin && !allowedOrigin(origin)) {
    sendJson(res, 403, { ok: false, error: 'origin_not_allowed' });
    return;
  }
  let reqUrl;
  try { reqUrl = new URL(req.url, 'http://' + host + ':' + port); }
  catch (_) { sendJson(res, 400, { ok: false, error: 'invalid_request_url' }); return; }

  if (req.method === 'OPTIONS') {
    res.writeHead(204);
    res.end();
    return;
  }
  if (reqUrl.pathname !== '/api/review-results') {
    sendJson(res, 404, { ok: false, error: 'not_found: only /api/review-results is available' });
    return;
  }
  if (req.method !== 'GET' && req.method !== 'POST') {
    res.setHeader('Allow', 'GET, POST, OPTIONS');
    sendJson(res, 405, { ok: false, error: 'method_not_allowed: use GET or POST' });
    return;
  }
  if (!keyMatches(reqUrl)) {
    sendJson(res, 401, { ok: false, error: 'invalid_key: reload the page from the supplied docs/review/index.html' });
    return;
  }

  if (req.method === 'GET') {
    const current = await pending;
    sendJson(res, 200, { ok: true, result: loadCurrent() });
    return;
  }

  const body = await readBody(req);
  const batches = validateResult(body);
  // Serialize writes inside this process; revision is always owned by the file on disk.
  const operation = pending.catch(() => {}).then(() => {
    if (saving) throw new HttpError(409, 'save_in_progress');
    saving = true;
    try {
      const current = loadCurrent();
      const next = {
        schemaVersion: 1,
        revision: current.revision + 1,
        updatedAt: new Date().toISOString(),
        batches
      };
      writeAtomically(next);
      console.log('[review-hub] saved revision ' + next.revision + ' at ' + next.updatedAt);
      return next;
    } finally {
      saving = false;
    }
  });
  pending = operation.catch(() => {});
  const next = await operation;
  sendJson(res, 200, { ok: true, result: next });
}

const server = http.createServer((req, res) => {
  handle(req, res).catch((err) => {
    const status = err instanceof HttpError ? err.status : 500;
    const message = err instanceof HttpError ? err.message : ('internal_error: ' + (err && err.message ? err.message : 'unknown'));
    if (!res.headersSent) sendJson(res, status, { ok: false, error: message });
    else res.end();
    if (status >= 500) console.error('[review-hub] request failed: ' + message);
  });
});
server.requestTimeout = 15000;
server.headersTimeout = 10000;

server.on('error', (err) => {
  if (err.code === 'EADDRINUSE') console.error('[review-hub] 127.0.0.1:' + port + ' is already in use. Is another review hub running?');
  else console.error('[review-hub] server error: ' + err.message);
  process.exitCode = 1;
});

try { ensureInitialStore(); }
catch (err) {
  console.error('[review-hub] Cannot initialize results file: ' + (err && err.message ? err.message : err));
  process.exit(1);
}

server.listen(port, host, () => {
  console.log('[review-hub] listening on http://' + host + ':' + port);
  console.log('[review-hub] results: ' + resultsFile);
});
