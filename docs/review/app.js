/* 09-rust-engine · local review desk. No external dependencies or network requests. */
(function () {
  'use strict';

  var cfg = window.REVIEW_HUB;
  var batchesEl = document.getElementById('batches');
  if (!cfg || !Array.isArray(cfg.batches)) {
    batchesEl.innerHTML = '<div class="empty-state">审核配置没有加载成功，请确认 review-data.js 与 index.html 位于同一目录。</div>';
    return;
  }

  var STORE_KEY = 'rust-engine-review-desk:v1:' + cfg.project;
  var CHOICES = ['pending', 'approved', 'changes_requested'];
  var ZOOMS = [1, 1.5, 2, 2.5, 3];
  var ITEM_LABEL = { pending: '待判断', approved: '通过', changes_requested: '需修改' };
  var BATCH_LABEL = { pending: '待你审核', approved: '已同意验收', changes_requested: '退回修改' };
  var RAIL_LABEL = { pending: '待审', approved: '已同意', changes_requested: '已退回' };
  var FILENAME = 'review-results.json';

  var $ = function (id) { return document.getElementById(id); };
  var saveStatusEl = $('saveStatus');
  var saveLabelEl = $('saveLabel');
  var retryBtn = $('retryBtn');
  var offlineBar = $('offlineBar');
  var viewerEl = $('viewer');
  var viewerBody = $('viewerBody');
  var toastEl = $('toast');

  function pad2(n) { return n < 10 ? '0' + n : String(n); }
  function esc(value) {
    return String(value == null ? '' : value)
      .replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;').replace(/'/g, '&#39;');
  }
  function validIso(value) {
    return typeof value === 'string' && !isNaN(Date.parse(value)) ? value : null;
  }
  function isoTime(value) {
    var ms = Date.parse(value || '');
    return isNaN(ms) ? 0 : ms;
  }
  function fmtClock(value) {
    var d = new Date(value || '');
    if (isNaN(d.getTime())) return '—';
    return pad2(d.getHours()) + ':' + pad2(d.getMinutes()) + ':' + pad2(d.getSeconds());
  }
  function fmtStamp(value) {
    var d = new Date(value || '');
    if (isNaN(d.getTime())) return '尚无记录';
    return pad2(d.getMonth() + 1) + '-' + pad2(d.getDate()) + ' ' + pad2(d.getHours()) + ':' + pad2(d.getMinutes()) + ':' + pad2(d.getSeconds());
  }

  var ICON_CHECK = '<svg viewBox="0 0 20 20" width="15" height="15" aria-hidden="true"><path d="m4.5 10.4 3.4 3.4 7.6-7.8" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>';
  var ICON_X = '<svg viewBox="0 0 20 20" width="15" height="15" aria-hidden="true"><path d="m5.5 5.5 9 9m0-9-9 9" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round"/></svg>';
  var ICON_ZOOM = '<svg viewBox="0 0 20 20" width="13" height="13" aria-hidden="true"><circle cx="8.6" cy="8.6" r="5.4" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="m12.7 12.7 3.8 3.8M8.6 6.1v5m-2.5-2.5h5" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/></svg>';

  /* ---------- Schema and local storage ---------- */
  function emptyResult() {
    return { schemaVersion: 1, revision: 0, updatedAt: null, batches: {} };
  }
  function normalizeChoice(value) {
    return CHOICES.indexOf(value) >= 0 ? value : 'pending';
  }
  function normalizeResult(raw) {
    raw = raw && typeof raw === 'object' ? raw : {};
    var out = emptyResult();
    out.revision = typeof raw.revision === 'number' && isFinite(raw.revision) && raw.revision >= 0 ? Math.floor(raw.revision) : 0;
    out.updatedAt = validIso(raw.updatedAt);
    var rawBatches = raw.batches && typeof raw.batches === 'object' ? raw.batches : {};
    cfg.batches.forEach(function (bc) {
      var rb = rawBatches[bc.id] && typeof rawBatches[bc.id] === 'object' ? rawBatches[bc.id] : {};
      var nb = { decision: normalizeChoice(rb.decision), note: typeof rb.note === 'string' ? rb.note : '', updatedAt: validIso(rb.updatedAt), items: {} };
      var rawItems = rb.items && typeof rb.items === 'object' ? rb.items : {};
      bc.items.forEach(function (ic) {
        var ri = rawItems[ic.id] && typeof rawItems[ic.id] === 'object' ? rawItems[ic.id] : {};
        nb.items[ic.id] = { decision: normalizeChoice(ri.decision), note: typeof ri.note === 'string' ? ri.note : '' };
      });
      out.batches[bc.id] = nb;
    });
    return out;
  }
  function readLocal() {
    try {
      var raw = window.localStorage.getItem(STORE_KEY);
      if (!raw) return null;
      var parsed = JSON.parse(raw);
      return parsed && typeof parsed === 'object' ? normalizeResult(parsed) : null;
    } catch (err) { return null; }
  }
  function persistLocal() {
    try { window.localStorage.setItem(STORE_KEY, JSON.stringify(result)); return true; }
    catch (err) { return false; }
  }

  var localAtBoot = readLocal();
  var result = localAtBoot || normalizeResult(null);
  var lastStamp = Math.max(Date.now(), isoTime(result.updatedAt));
  var lastSavedAt = null;
  var lastError = '';
  var saveState = 'connecting';
  var dirty = false;
  var editSeq = 0;
  var saving = false;
  var connecting = false;
  var saveTimer = null;
  var reconnectTimer = null;
  var toastTimer = null;

  function nowStamp() {
    var t = Date.now();
    if (t <= lastStamp) t = lastStamp + 1;
    lastStamp = t;
    return new Date(t).toISOString();
  }
  function batchConfig(batchId) {
    for (var i = 0; i < cfg.batches.length; i++) if (cfg.batches[i].id === batchId) return cfg.batches[i];
    return null;
  }
  function itemConfig(batchCfg, itemId) {
    for (var i = 0; i < batchCfg.items.length; i++) if (batchCfg.items[i].id === itemId) return batchCfg.items[i];
    return null;
  }
  function ensureBatch(batchId) {
    var b = result.batches[batchId];
    if (!b) {
      b = { decision: 'pending', note: '', updatedAt: null, items: {} };
      result.batches[batchId] = b;
    }
    return b;
  }
  function ensureItem(batch, itemId) {
    var it = batch.items[itemId];
    if (!it) {
      it = { decision: 'pending', note: '' };
      batch.items[itemId] = it;
    }
    return it;
  }
  function getBatch(batchId) { return result.batches[batchId] || { decision: 'pending', note: '', updatedAt: null, items: {} }; }
  function getItem(batchId, itemId) {
    var b = getBatch(batchId);
    return b.items[itemId] || { decision: 'pending', note: '' };
  }

  /* ---------- Save bridge (localhost only; explicit download/localStorage fallback) ---------- */
  function apiRequest(method, body) {
    var controller = new AbortController();
    var timer = setTimeout(function () { controller.abort(); }, 5500);
    var opts = { method: method, cache: 'no-store', headers: { 'Accept': 'application/json' }, signal: controller.signal };
    if (body !== undefined) {
      opts.headers['Content-Type'] = 'application/json';
      opts.body = JSON.stringify(body);
    }
    var url = cfg.api.url + '?key=' + encodeURIComponent(cfg.api.key);
    return fetch(url, opts).then(function (res) {
      return res.text().then(function (text) {
        var payload = null;
        try { payload = JSON.parse(text); } catch (err) { /* handled below */ }
        if (!res.ok || !payload || payload.ok !== true) {
          throw new Error(payload && payload.error ? payload.error : ('本地保存服务返回错误（HTTP ' + res.status + '）'));
        }
        return payload.result;
      });
    }).catch(function (err) {
      if (err && err.name === 'AbortError') throw new Error('本地保存服务响应超时');
      throw err;
    }).finally(function () { clearTimeout(timer); });
  }

  function scheduleSave(delay) {
    clearTimeout(saveTimer);
    saveTimer = setTimeout(function () { saveTimer = null; flushSave(); }, delay);
  }
  function scheduleReconnect() {
    clearTimeout(reconnectTimer);
    reconnectTimer = setTimeout(function () {
      reconnectTimer = null;
      if (saveState === 'offline') connect();
    }, 6500);
  }

  function flushSave() {
    if (saving || !dirty) {
      if (!dirty && saveState === 'saving') { saveState = 'online'; syncChrome(); }
      return;
    }
    if (saveState === 'offline' || saveState === 'connecting') return;
    clearTimeout(saveTimer);
    saveTimer = null;
    saving = true;
    var sentSeq = editSeq;
    var payload = JSON.parse(JSON.stringify(result));
    saveState = 'saving';
    syncChrome();
    apiRequest('POST', payload).then(function (raw) {
      saving = false;
      var canonical = normalizeResult(raw);
      lastError = '';
      lastSavedAt = canonical.updatedAt;
      lastStamp = Math.max(lastStamp, isoTime(canonical.updatedAt));
      if (sentSeq === editSeq) {
        result = canonical;
        dirty = false;
        persistLocal();
        saveState = 'online';
        syncChrome();
      } else {
        result.revision = canonical.revision;
        dirty = true;
        persistLocal();
        saveState = 'saving';
        syncChrome();
        scheduleSave(0);
      }
    }).catch(function (err) {
      saving = false;
      lastError = (err && err.message) ? err.message : '无法连接本地保存服务';
      dirty = true;
      saveState = 'offline';
      syncChrome();
      scheduleReconnect();
    });
  }

  function connect() {
    clearTimeout(reconnectTimer);
    reconnectTimer = null;
    if (connecting) return;
    connecting = true;
    var seqAtStart = editSeq;
    lastError = '';
    saveState = 'connecting';
    syncChrome();
    apiRequest('GET').then(function (raw) {
      var remote = normalizeResult(raw);
      lastSavedAt = remote.updatedAt;
      lastStamp = Math.max(lastStamp, isoTime(remote.updatedAt));
      if (seqAtStart !== editSeq) {
        result.revision = remote.revision;
        dirty = true;
        persistLocal();
        saveState = 'saving';
        syncChrome();
        flushSave();
        return;
      }
      var local = readLocal();
      var localTime = local ? isoTime(local.updatedAt) : 0;
      if (local && localTime > isoTime(remote.updatedAt)) {
        result = local;
        result.revision = remote.revision;
        dirty = true;
        persistLocal();
        saveState = 'saving';
        renderAll();
        flushSave();
      } else {
        result = remote;
        dirty = false;
        persistLocal();
        saveState = 'online';
        renderAll();
      }
    }).catch(function (err) {
      lastError = (err && err.message) ? err.message : '无法连接本地保存服务';
      if (seqAtStart === editSeq) {
        var local = readLocal();
        if (local) result = local;
        dirty = !!(local && isoTime(local.updatedAt) > 0);
      }
      saveState = 'offline';
      syncChrome();
      scheduleReconnect();
    }).finally(function () { connecting = false; });
  }

  function commitLocal(delay) {
    editSeq += 1;
    dirty = true;
    var stored = persistLocal();
    if (!stored) lastError = '浏览器不允许本机暂存，请使用“下载结果”留档。';
    if (saveState === 'online' || saveState === 'saving') {
      saveState = 'saving';
      scheduleSave(delay);
    } else if (saveState === 'offline') {
      scheduleReconnect();
    }
    autoGrowAll();
    syncChrome();
  }

  /* ---------- UI state ---------- */
  function updateSaveUi() {
    if (!saveStatusEl) return;
    saveStatusEl.dataset.state = saveState;
    var labels = {
      connecting: '正在连接保存服务…',
      online: '已保存至文件' + (lastSavedAt ? ' · ' + fmtClock(lastSavedAt) : ''),
      saving: '正在保存更改…',
      offline: '未连接 · 选择已暂存本机'
    };
    saveLabelEl.textContent = labels[saveState];
    saveStatusEl.title = lastError || '';
    retryBtn.hidden = saveState !== 'offline';
    offlineBar.hidden = saveState !== 'offline';
  }
  function updateStats() {
    var total = cfg.batches.length;
    var open = 0;
    cfg.batches.forEach(function (bc) {
      var b = getBatch(bc.id);
      if (b.decision === 'pending') open += 1;
      bc.items.forEach(function (ic) { if (getItem(bc.id, ic.id).decision === 'pending') open += 1; });
    });
    $('pendingCount').textContent = String(open);
    $('decidedCount').textContent = String(total + cfg.batches.reduce(function (n, bc) { return n + bc.items.length; }, 0) - open);
    var text = '尚无记录';
    if (saveState === 'connecting') text = lastSavedAt ? fmtStamp(lastSavedAt) : '读取中…';
    else if (lastSavedAt) text = fmtStamp(lastSavedAt);
    else if (dirty || saveState === 'offline') text = '待写入文件';
    $('lastUpdated').textContent = text;
  }
  function updateFileMeta() {
    var text;
    if (saveState === 'offline') text = '本机暂存，尚未写入结果文件';
    else if (saveState === 'connecting') text = '正在读取结果文件…';
    else if (saveState === 'saving') text = lastSavedAt ? '正在写入新选择…' : '正在写入结果文件…';
    else text = '已写入 ' + FILENAME + ' · rev ' + result.revision + ' · ' + fmtClock(lastSavedAt);
    var nodes = document.querySelectorAll('[data-role="file-meta"]');
    for (var i = 0; i < nodes.length; i++) {
      nodes[i].textContent = text;
      nodes[i].dataset.state = saveState === 'offline' ? 'offline' : (saveState === 'online' ? 'saved' : saveState);
    }
  }
  function syncChrome() {
    updateSaveUi();
    updateStats();
    updateFileMeta();
  }

  /* ---------- Rendering ---------- */
  function statusChip(state, kind) {
    var label = kind === 'batch' ? BATCH_LABEL[state] : ITEM_LABEL[state];
    return '<span class="status-chip" data-state="' + state + '">' + label + '</span>';
  }
  function renderRail() {
    var currentId = '';
    for (var i = 0; i < cfg.batches.length; i++) {
      if (getBatch(cfg.batches[i].id).decision === 'pending') { currentId = cfg.batches[i].id; break; }
    }
    if (!currentId && cfg.batches.length) currentId = cfg.batches[0].id;
    $('railCount').textContent = String(cfg.batches.length);
    $('railNav').innerHTML = cfg.batches.map(function (bc) {
      var state = getBatch(bc.id).decision;
      return '<a class="rail-item' + (bc.id === currentId ? ' is-current' : '') + '" href="#' + esc(bc.id) + '" data-rail-batch="' + esc(bc.id) + '" data-state="' + state + '">' +
        '<span class="rail-index">' + esc(bc.index) + '</span>' +
        '<span class="rail-copy"><strong>' + esc(bc.short) + '</strong><span>' + esc(bc.navTitle) + '</span></span>' +
        '<span class="rail-state">' + RAIL_LABEL[state] + '</span></a>';
    }).join('');
  }
  function renderShot(batch, item, role, src, label, alt, links) {
    var isActual = role === 'actual';
    var view = isActual ? 'actual' : 'reference';
    return '<figure class="shot ' + (isActual ? 'is-actual' : 'is-reference') + '">' +
      '<figcaption class="shot-head"><span class="shot-label"><span class="shot-mark" aria-hidden="true"></span>' + label + '</span>' +
      '<span class="shot-links">' + links + '</span></figcaption>' +
      '<button type="button" class="shot-open" data-action="view" data-batch="' + esc(batch.id) + '" data-item="' + esc(item.id) + '" data-view="' + view + '" aria-label="放大查看：' + esc(item.title + ' · ' + (isActual ? '实机截图' : '设计参考')) + '">' +
      '<img src="' + esc(src) + '" width="' + esc(item.width) + '" height="' + esc(item.height) + '" alt="' + esc(alt) + '" draggable="false">' +
      '<span class="zoom-hint">' + ICON_ZOOM + '点击放大</span></button></figure>';
  }
  function renderBatch(batch) {
    var b = getBatch(batch.id);
    var state = b.decision;
    var hint = state === 'approved'
      ? '已记下整批同意验收。若之后把某张改为“需修改”，整批结论会自动改为“不同意”。'
      : state === 'changes_requested'
        ? '已记下整批退回修改。请在下方写明具体位置和期望；再次选择“同意验收”即可覆盖此结论（仍存在需修改的单张时除外）。'
        : '“同意验收”会把尚未表态的截图一并记为通过；只要有任意一张标记为“需修改”，就不能整批同意。';
    var itemsHtml = batch.items.map(function (item) {
      var it = getItem(batch.id, item.id);
      var approved = it.decision === 'approved';
      var rejected = it.decision === 'changes_requested';
      var actualLinks = '<a href="' + esc(item.image) + '" target="_blank" rel="noopener">原图 <span aria-hidden="true">↗</span></a>';
      if (item.prototype) actualLinks += '<a href="' + esc(item.prototype) + '" target="_blank" rel="noopener">交互原型 <span aria-hidden="true">↗</span></a>';
      actualLinks += '<a href="#" data-action="view" data-batch="' + esc(batch.id) + '" data-item="' + esc(item.id) + '" data-view="actual">对比查看</a>';
      var refLinks = '<a href="' + esc(item.reference) + '" target="_blank" rel="noopener">设计原图 <span aria-hidden="true">↗</span></a>' +
        '<a href="#" data-action="view" data-batch="' + esc(batch.id) + '" data-item="' + esc(item.id) + '" data-view="compare">并排查看</a>';
      return '<article class="review-item" data-item="' + esc(item.id) + '">' +
        '<div class="item-head"><span class="item-index" aria-hidden="true">' + esc(item.index) + '</span>' +
        '<div class="item-heading"><h3>' + esc(item.title) + '</h3><p class="item-lead">' + esc(item.lead) + '</p></div>' +
        statusChip(it.decision, 'item') + '</div>' +
        '<div class="shot-grid">' +
        renderShot(batch, item, 'actual', item.image, '实机截图 · v0.7.0', item.alt, actualLinks) +
        renderShot(batch, item, 'reference', item.reference, 'Stitch · 设计参考', item.referenceAlt, refLinks) +
        '</div>' +
        '<div class="item-controls"><div class="vote-row"><span class="control-label">你对这张图的结论</span>' +
        '<div class="vote-group" role="group" aria-label="' + esc(item.title + ' 的单张结论') + '">' +
        '<button type="button" class="vote vote-approve" data-action="item-decision" data-batch="' + esc(batch.id) + '" data-item="' + esc(item.id) + '" data-value="approved" aria-pressed="' + approved + '">' + ICON_CHECK + '<span>通过</span></button>' +
        '<button type="button" class="vote vote-reject" data-action="item-decision" data-batch="' + esc(batch.id) + '" data-item="' + esc(item.id) + '" data-value="changes_requested" aria-pressed="' + rejected + '">' + ICON_X + '<span>需修改</span></button>' +
        '</div></div>' +
        '<div class="note-field"><label class="note-label" for="note-' + esc(batch.id) + '-' + esc(item.id) + '">这张的修改意见 <em>选填 · 哪里不对、希望改成什么</em></label>' +
        '<textarea id="note-' + esc(batch.id) + '-' + esc(item.id) + '" class="note-input" rows="1" data-note="item" data-batch="' + esc(batch.id) + '" data-item="' + esc(item.id) + '" placeholder="例如：右上角状态文字太小，建议增大字号。">' + esc(it.note) + '</textarea></div></div></article>';
    }).join('');
    var finalHtml = '<aside class="batch-final" data-batch="' + esc(batch.id) + '" aria-label="' + esc(batch.title + ' 整批结论') + '">' +
      '<div class="final-row"><div class="final-copy"><div class="section-label">YOUR CALL · 整批结论</div>' +
      '<h3>这一批是否可以验收？</h3><p class="final-hint" data-state="' + state + '" data-role="batch-hint">' + hint + '</p></div>' +
      '<div class="final-actions" role="group" aria-label="整批验收结论">' +
      '<button type="button" class="final-btn approve" data-action="batch-decision" data-batch="' + esc(batch.id) + '" data-value="approved" aria-pressed="' + (state === 'approved') + '">' + ICON_CHECK + '<span>同意验收</span></button>' +
      '<button type="button" class="final-btn reject" data-action="batch-decision" data-batch="' + esc(batch.id) + '" data-value="changes_requested" aria-pressed="' + (state === 'changes_requested') + '">' + ICON_X + '<span>不同意，退回修改</span></button>' +
      '</div></div>' +
      '<div class="note-field final-note"><label class="note-label" for="note-' + esc(batch.id) + '-batch">整批补充意见 <em>选填 · 如需修改，请尽量写明具体对象</em></label>' +
      '<textarea id="note-' + esc(batch.id) + '-batch" class="note-input" rows="2" data-note="batch" data-batch="' + esc(batch.id) + '" placeholder="写下你的整体判断，或需要一起调整的地方。">' + esc(b.note) + '</textarea></div>' +
      '<div class="final-foot"><span>点选即记，可随时改选；提交前请确认整批结论。</span><span class="file-meta" data-role="file-meta"></span></div></aside>';
    return '<section class="batch" id="' + esc(batch.id) + '" data-batch="' + esc(batch.id) + '" aria-labelledby="title-' + esc(batch.id) + '">' +
      '<header class="batch-head"><div class="batch-topline"><span class="batch-tag">' + esc(batch.tag) + '</span>' + statusChip(state, 'batch') + '</div>' +
      '<h2 id="title-' + esc(batch.id) + '">' + esc(batch.title) + '</h2><p class="batch-summary">' + esc(batch.summary) + '</p>' +
      '<div class="batch-meta"><p><strong>本轮范围</strong>　' + esc(batch.scope) + '</p><p><strong>怎么算同意</strong>　' + esc(batch.approveHint) + '</p></div></header>' +
      itemsHtml + finalHtml + '</section>';
  }
  function renderAll() {
    if (!cfg.batches.length) {
      batchesEl.innerHTML = '<div class="empty-state">当前没有需要你审核的图和结论。这里会保持轻量，只在你需要拍板时出现新批次。</div>';
    } else {
      batchesEl.innerHTML = cfg.batches.map(renderBatch).join('');
    }
    renderRail();
    syncChrome();
    autoGrowAll();
  }
  function autoGrowAll() {
    var areas = document.querySelectorAll('textarea.note-input');
    for (var i = 0; i < areas.length; i++) autoGrow(areas[i]);
  }
  function autoGrow(el) {
    el.style.height = 'auto';
    el.style.height = Math.min(Math.max(el.scrollHeight + 2, 42), 180) + 'px';
  }

  /* ---------- Decisions ---------- */
  function showToast(message, kind) {
    toastEl.hidden = false;
    toastEl.dataset.kind = kind || 'info';
    toastEl.textContent = message;
    clearTimeout(toastTimer);
    toastTimer = setTimeout(function () { toastEl.hidden = true; }, kind === 'error' ? 5600 : 3800);
  }
  function focusAction(action, batchId, itemId, value) {
    var selector = '[data-action="' + action + '"][data-batch="' + batchId + '"]' + (itemId ? '[data-item="' + itemId + '"]' : '') + '[data-value="' + value + '"]';
    var el = document.querySelector(selector);
    if (el) el.focus({ preventScroll: true });
  }
  function decideItem(batchId, itemId, value) {
    var bc = batchConfig(batchId);
    var ic = bc && itemConfig(bc, itemId);
    if (!bc || !ic || (value !== 'approved' && value !== 'changes_requested')) return;
    var b = ensureBatch(batchId);
    var it = ensureItem(b, itemId);
    if (it.decision === value) {
      showToast('第 ' + ic.index + ' 张已经是「' + ITEM_LABEL[value] + '」，无需重复记录。', 'info');
      return;
    }
    it.decision = value;
    var extra = '';
    if (value === 'changes_requested' && b.decision === 'approved') {
      b.decision = 'changes_requested';
      extra = ' 整批结论已自动改为「不同意，退回修改」。';
    }
    var mark = nowStamp();
    b.updatedAt = mark;
    result.updatedAt = mark;
    commitLocal(0);
    renderAll();
    focusAction('item-decision', batchId, itemId, value);
    showToast('已记下：第 ' + ic.index + ' 张「' + ic.title + '」→ ' + ITEM_LABEL[value] + '。' + extra, value === 'approved' ? 'success' : 'info');
  }
  function decideBatch(batchId, value) {
    var bc = batchConfig(batchId);
    if (!bc || (value !== 'approved' && value !== 'changes_requested')) return;
    var b = ensureBatch(batchId);
    var autoCount = 0;
    if (value === 'approved') {
      var blockers = bc.items.filter(function (ic) { return getItem(batchId, ic.id).decision === 'changes_requested'; });
      if (blockers.length) {
        showToast('还不能同意：第 ' + blockers.map(function (ic) { return ic.index; }).join('、') + ' 张仍标记为「需修改」。请先把这些单张改为「通过」，或将整批改为「不同意」。', 'error');
        return;
      }
      if (b.decision === 'approved' && bc.items.every(function (ic) { return getItem(batchId, ic.id).decision === 'approved'; })) {
        showToast('这一批已经是「同意验收」，无需重复记录。', 'info');
        return;
      }
      bc.items.forEach(function (ic) {
        var it = ensureItem(b, ic.id);
        if (it.decision === 'pending') { it.decision = 'approved'; autoCount += 1; }
      });
      b.decision = 'approved';
    } else {
      if (b.decision === 'changes_requested') {
        showToast('这一批已经是「不同意，退回修改」，无需重复记录。', 'info');
        return;
      }
      b.decision = 'changes_requested';
    }
    var mark = nowStamp();
    b.updatedAt = mark;
    result.updatedAt = mark;
    commitLocal(0);
    renderAll();
    focusAction('batch-decision', batchId, '', value);
    if (value === 'approved') {
      showToast('已记下：整批同意验收。' + (autoCount > 0 ? ' 同时把 ' + autoCount + ' 张未表态的截图记为通过。' : ''), 'success');
    } else {
      showToast('已记下：整批不同意，退回修改。请在下方写明修改意见。', 'info');
    }
  }
  function handleNote(input) {
    var batchId = input.dataset.batch;
    var scope = input.dataset.note;
    var b = ensureBatch(batchId);
    var target = scope === 'batch' ? b : ensureItem(b, input.dataset.item);
    if (target.note === input.value) return;
    target.note = input.value;
    var mark = nowStamp();
    b.updatedAt = mark;
    result.updatedAt = mark;
    autoGrow(input);
    commitLocal(650);
  }

  /* ---------- Image viewer ---------- */
  var viewer = { batchId: null, itemId: null, mode: 'compare', zoom: 1 };
  function paneImgs() { return viewerEl.querySelectorAll('.viewer-scroll'); }
  function renderViewer(keepPosition) {
    var bc = batchConfig(viewer.batchId);
    var ic = bc && itemConfig(bc, viewer.itemId);
    if (!ic) return;
    var old = [];
    if (keepPosition) {
      var prev = paneImgs();
      for (var i = 0; i < prev.length; i++) {
        var prevMaxL = prev[i].scrollWidth - prev[i].clientWidth;
        var prevMaxT = prev[i].scrollHeight - prev[i].clientHeight;
        old.push({ x: prevMaxL > 0 ? prev[i].scrollLeft / prevMaxL : 0.5, y: prevMaxT > 0 ? prev[i].scrollTop / prevMaxT : 0.5 });
      }
    }
    var zoomPct = viewer.zoom * 100;
    function pane(role, label, src, width, alt) {
      return '<div class="viewer-pane" data-pane="' + role + '"><div class="viewer-pane-head"><span>' + label + ' · ' + width + ' px 宽</span><a href="' + esc(src) + '" target="_blank" rel="noopener">在新标签打开原图 <span aria-hidden="true">↗</span></a></div>' +
        '<div class="viewer-scroll" tabindex="0" aria-label="' + esc(label + '，可滚动查看') + '"><img src="' + esc(src) + '" width="' + width + '" height="' + ic.height + '" alt="' + esc(alt) + '" draggable="false" style="width:' + zoomPct + '%"></div></div>';
    }
    var actualPane = pane('actual', '实机截图', ic.image, ic.width, ic.alt);
    var refPane = pane('reference', 'Stitch 设计参考', ic.reference, ic.width, ic.referenceAlt);
    if (viewer.mode === 'actual') viewerBody.innerHTML = '<div class="viewer-single">' + actualPane + '</div>';
    else if (viewer.mode === 'reference') viewerBody.innerHTML = '<div class="viewer-single">' + refPane + '</div>';
    else viewerBody.innerHTML = '<div class="viewer-compare">' + actualPane + refPane + '</div>';
    var modeBtns = viewerEl.querySelectorAll('[data-view-mode]');
    for (var j = 0; j < modeBtns.length; j++) modeBtns[j].setAttribute('aria-pressed', String(modeBtns[j].dataset.viewMode === viewer.mode));
    var zoomIndex = ZOOMS.indexOf(viewer.zoom);
    $('zoomLabel').textContent = Math.round(zoomPct) + '%';
    $('zoomOut').disabled = zoomIndex <= 0;
    $('zoomIn').disabled = zoomIndex >= ZOOMS.length - 1;
    $('zoomFit').disabled = viewer.zoom === 1;
    var now = paneImgs();
    for (var k = 0; k < now.length; k++) {
      if (keepPosition && old[k]) {
        // Preserve the same relative focal point when changing magnification.
        var maxL = now[k].scrollWidth - now[k].clientWidth;
        var maxT = now[k].scrollHeight - now[k].clientHeight;
        if (maxL > 0) now[k].scrollLeft = maxL * old[k].x;
        if (maxT > 0) now[k].scrollTop = maxT * old[k].y;
      }
    }
  }
  function openViewer(batchId, itemId, mode) {
    var bc = batchConfig(batchId);
    var ic = bc && itemConfig(bc, itemId);
    if (!ic) return;
    viewer.batchId = batchId;
    viewer.itemId = itemId;
    viewer.mode = mode === 'actual' || mode === 'reference' ? mode : 'compare';
    viewer.zoom = 1;
    $('viewerTitle').textContent = ic.index + ' · ' + ic.title;
    $('viewerRaw').href = ic.image;
    renderViewer(false);
    document.documentElement.style.overflow = 'hidden';
    if (typeof viewerEl.showModal === 'function') {
      if (!viewerEl.open) viewerEl.showModal();
    } else {
      viewerEl.setAttribute('open', '');
    }
    $('viewerClose').focus();
  }
  function closeViewer() {
    if (typeof viewerEl.close === 'function' && viewerEl.open) viewerEl.close();
    else viewerEl.removeAttribute('open');
    document.documentElement.style.overflow = '';
  }
  function setZoom(next) {
    if (ZOOMS.indexOf(next) < 0) return;
    viewer.zoom = next;
    renderViewer(true);
  }

  /* ---------- Export fallback ---------- */
  function downloadSnapshot() {
    var payload = JSON.stringify(result, null, 2) + '\n';
    var blob = new Blob([payload], { type: 'application/json' });
    var url = URL.createObjectURL(blob);
    var link = document.createElement('a');
    link.href = url;
    link.download = FILENAME;
    document.body.appendChild(link);
    link.click();
    link.remove();
    setTimeout(function () { URL.revokeObjectURL(url); }, 1500);
    showToast(dirty ? '已下载本机快照（含尚未写入文件的更改）。可把该文件放到 docs/review/ 下并告诉我“继续”。' : '已下载最新结果快照。', 'success');
  }

  /* ---------- Events ---------- */
  document.addEventListener('click', function (event) {
    var el = event.target && event.target.closest ? event.target.closest('[data-action]') : null;
    if (!el) return;
    var action = el.dataset.action;
    if (action === 'view') {
      event.preventDefault();
      openViewer(el.dataset.batch, el.dataset.item, el.dataset.view);
    } else if (action === 'item-decision') {
      decideItem(el.dataset.batch, el.dataset.item, el.dataset.value);
    } else if (action === 'batch-decision') {
      decideBatch(el.dataset.batch, el.dataset.value);
    }
  });
  document.addEventListener('input', function (event) {
    var ta = event.target && event.target.matches ? event.target.closest('textarea[data-note]') : null;
    if (ta) handleNote(ta);
  });
  retryBtn.addEventListener('click', function () { if (saveState === 'offline') connect(); });
  $('retryInlineBtn').addEventListener('click', function () { if (saveState === 'offline') connect(); });
  $('downloadBtn').addEventListener('click', downloadSnapshot);
  $('downloadInlineBtn').addEventListener('click', downloadSnapshot);

  $('viewerClose').addEventListener('click', closeViewer);
  viewerEl.addEventListener('close', function () { document.documentElement.style.overflow = ''; });
  viewerEl.addEventListener('cancel', function () { document.documentElement.style.overflow = ''; });
  viewerEl.addEventListener('click', function (event) { if (event.target === viewerEl) closeViewer(); });
  var modeBtns = viewerEl.querySelectorAll('[data-view-mode]');
  for (var m = 0; m < modeBtns.length; m++) {
    modeBtns[m].addEventListener('click', function () {
      viewer.mode = this.dataset.viewMode;
      viewer.zoom = 1;
      renderViewer(false);
    });
  }
  $('zoomOut').addEventListener('click', function () { setZoom(ZOOMS[Math.max(0, ZOOMS.indexOf(viewer.zoom) - 1)]); });
  $('zoomIn').addEventListener('click', function () { setZoom(ZOOMS[Math.min(ZOOMS.length - 1, ZOOMS.indexOf(viewer.zoom) + 1)]); });
  $('zoomFit').addEventListener('click', function () { setZoom(1); });
  window.addEventListener('online', function () { if (saveState === 'offline') connect(); });
  document.addEventListener('visibilitychange', function () { if (!document.hidden && saveState === 'offline') connect(); });

  renderAll();
  connect();
})();
