import { icon } from './icons.js';
import {
  loadStore,
  saveKey,
  uid,
  parseDesktopConfig,
  exportDesktopConfig,
  parseCommandGroupsJson,
  commandVariables,
  renderCommand,
} from './storage.js';
import { createUpdater } from './update.js';

const $ = (s) => document.querySelector(s);
const app = $('#app');
const headerEl = $('#header');
const pageEl = $('#page');
const navEl = $('#nav');
const overlayEl = $('#overlay');
const toastEl = $('#toast');

const core = window.__TAURI__?.core;
const tauriEvent = window.__TAURI__?.event;
const android = window.LvAndroid;

const esc = (s) =>
  String(s ?? '').replace(
    /[&<>"']/g,
    (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c],
  );

const fmtSize = (n = 0) =>
  n < 1024 ? `${n} B` : n < 1048576 ? `${(n / 1024).toFixed(1)} KB` : `${(n / 1048576).toFixed(1)} MB`;

const joinPosix = (dir, name) => `${String(dir || '/').replace(/\/+$/, '')}/${name}`;
const parentPosix = (dir) => {
  const clean = String(dir || '/').replace(/\/+$/, '');
  if (!clean || clean === '/') return '/';
  const i = clean.lastIndexOf('/');
  return i <= 0 ? '/' : clean.slice(0, i);
};

let toastTimer = 0;
let zoomHudTimer = 0;
function toast(msg) {
  toastEl.textContent = msg;
  toastEl.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => {
    toastEl.hidden = true;
    toastTimer = 0;
  }, 2400);
}

function showZoomHud(sizePx) {
  const hud = $('#zoomHud');
  if (!hud) return;
  hud.textContent = `${Number(sizePx).toFixed(1)}px`;
  hud.classList.add('show');
  clearTimeout(zoomHudTimer);
  zoomHudTimer = setTimeout(() => {
    const cur = $('#zoomHud');
    if (cur) cur.classList.remove('show');
    zoomHudTimer = 0;
  }, 900);
}

function attachPinchZoom(el, getSize, applySize, commitSize) {
  if (!el) return;
  let startDist = 0;
  let startSize = 12;
  let active = false;
  const dist = (touches) => {
    const dx = touches[0].clientX - touches[1].clientX;
    const dy = touches[0].clientY - touches[1].clientY;
    return Math.hypot(dx, dy);
  };
  el.addEventListener(
    'touchstart',
    (e) => {
      if (e.touches.length === 2) {
        active = true;
        startDist = Math.max(10, dist(e.touches));
        startSize = getSize();
      }
    },
    { passive: true },
  );
  el.addEventListener(
    'touchmove',
    (e) => {
      if (!active || e.touches.length !== 2) return;
      e.preventDefault();
      const ratio = dist(e.touches) / startDist;
      const next = Math.max(7, Math.min(22, Math.round(startSize * ratio * 2) / 2));
      if (next !== getSize()) {
        applySize(next);
        showZoomHud(next);
      }
    },
    { passive: false },
  );
  const finish = () => {
    if (!active) return;
    active = false;
    commitSize();
  };
  el.addEventListener('touchend', finish, { passive: true });
  el.addEventListener('touchcancel', finish, { passive: true });
}

async function invoke(cmd, args = {}) {
  if (!core?.invoke) throw new Error('Tauri 运行时不可用');
  try {
    return await core.invoke(cmd, args);
  } catch (err) {
    throw new Error(typeof err === 'string' ? err : err?.message || String(err));
  }
}

// Android 17 LAN permission gate (aligned with his-sim-tools)
let lanSeq = 1;
const lanWaiters = new Map();
window.lvHostAccess = (id, granted) => {
  const resolve = lanWaiters.get(id);
  if (resolve) {
    lanWaiters.delete(id);
    resolve(Boolean(granted));
  }
};
function ensureHostAccess(host) {
  if (!android?.checkHostAccess || !host) return Promise.resolve(true);
  const id = ++lanSeq;
  return new Promise((resolve) => {
    lanWaiters.set(id, resolve);
    android.checkHostAccess(String(host), id);
    setTimeout(() => {
      if (lanWaiters.has(id)) {
        lanWaiters.delete(id);
        resolve(true);
      }
    }, 30000);
  });
}

// Android SAF file picker bridge (with HTML <input type="file"> fallback in desktop browser)
let pickSeq = 1;
const pickWaiters = new Map();
window.lvFilePicked = (id, payload) => {
  const resolve = pickWaiters.get(id);
  if (resolve) {
    pickWaiters.delete(id);
    resolve(payload);
  }
};
function pickLocalFile(mime = '*/*') {
  if (android?.pickFile) {
    const id = ++pickSeq;
    return new Promise((resolve) => {
      pickWaiters.set(id, resolve);
      android.pickFile(id, mime);
    });
  }
  return new Promise((resolve) => {
    const inp = document.createElement('input');
    inp.type = 'file';
    inp.onchange = () => {
      const f = inp.files?.[0];
      if (!f) return resolve(null);
      const reader = new FileReader();
      reader.onload = () => {
        const res = String(reader.result || '');
        const b64 = res.includes(',') ? res.split(',')[1] : '';
        resolve({ name: f.name, base64: b64 });
      };
      reader.onerror = () => resolve({ error: '读取文件失败' });
      reader.readAsDataURL(f);
    };
    inp.click();
  });
}

function decodeBase64Utf8(b64) {
  const bin = atob(b64);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
  return new TextDecoder('utf-8').decode(bytes);
}

// Minimal safe ANSI SGR -> HTML converter
function ansiToHtml(raw) {
  const escaped = esc(raw);
  let open = false;
  const out = escaped.replace(/\x1b\[([0-9;]*)m/g, (_m, codes) => {
    const parts = String(codes || '0').split(';').map(Number);
    const cls = parts.find((c) => (c >= 31 && c <= 36) || (c >= 90 && c <= 96));
    let html = open ? '</span>' : '';
    if (cls) {
      html += `<span class="a-${cls}">`;
      open = true;
    } else {
      open = false;
    }
    return html;
  });
  return (open ? out + '</span>' : out).replace(/\x1b\[[0-9;?]*[A-Za-z]/g, '');
}

const store = loadStore();

// Secure credential vault backed by Android KeyStore (AES-GCM); in-memory fallback in browser preview.
const memSecrets = new Map();
function saveSecret(key, val) {
  if (!key) return false;
  if (typeof android?.saveSecret === 'function') return Boolean(android.saveSecret(key, String(val || '')));
  if (!val) memSecrets.delete(key);
  else memSecrets.set(key, String(val));
  return true;
}
function loadSecret(key) {
  if (!key) return '';
  if (typeof android?.loadSecret === 'function') return String(android.loadSecret(key) || '');
  return memSecrets.get(key) || '';
}
function hasSecret(key) {
  if (!key) return false;
  if (typeof android?.hasSecret === 'function') return Boolean(android.hasSecret(key));
  return memSecrets.has(key);
}
function deleteSecret(key) {
  if (!key) return false;
  if (typeof android?.deleteSecret === 'function') return Boolean(android.deleteSecret(key));
  memSecrets.delete(key);
  return true;
}
const sshSecretKey = (name) => `ssh:${name}`;
const jumpSecretKey = (name) => `jump:${name}`;
const webSecretKey = (addr, user) => `web:${addr}|${user}`;

function loadPresetWebNodes() {
  try {
    const raw = android?.presetWebNodes?.();
    if (!raw) return [];
    const list = JSON.parse(raw);
    if (!Array.isArray(list)) return [];
    return list
      .filter((n) => n && typeof n.name === 'string' && typeof n.url === 'string')
      .map((n, i) => ({
        id: `preset_web_${i}`,
        name: n.name,
        address: n.url,
        username: '',
        preset: true,
      }));
  } catch {
    return [];
  }
}

const presetWebNodes = loadPresetWebNodes();

function allWebNodes() {
  const presets = presetWebNodes.map((p) => ({
    ...p,
    username: store.presetUsers[p.address] || '',
  }));
  return [...presets, ...store.webNodes];
}

const state = {
  tab: 'connect', // connect | files | terminal | settings
  proto: 'ssh', // ssh | telnet | web
  landscape: false,
  termImmersive: false,
  busyText: '',

  sshConnected: null, // { name, host, port, home }
  lastSshConfig: null, // session-only in-memory config for quick reconnect
  remotePath: '/system/log',
  remoteEntries: [],
  fileTab: 'remote', // remote | local
  fileFilter: '',
  cachedFiles: [],

  openDocs: [], // [{ id, name, kind, remote, size, lines, packetCount, following, pageStart, rows, totalRows, searchQuery, searchRegex, filterToken, filterCount, matches, pcapProto, pcapIssueOnly, pcapData, pcapExpanded, pcapDetail, sqlTable, sqlQuery, sqlData }]
  activeDocId: null,

  termSessions: [], // [{ id, protocol, title, online, connectionId, periodic40, text, keepaliveInterval, keepaliveText }]
  activeTermId: null,

  sheetDismiss: null,
  sheetDismissable: true,
};

function detectLandscape() {
  if (typeof android?.isLandscape === 'function') {
    try {
      return Boolean(android.isLandscape());
    } catch {
      // fallback
    }
  }
  return window.innerWidth > window.innerHeight && window.innerHeight < 600;
}

function applyTheme() {
  const dark = Boolean(store.prefs.dark);
  app.dataset.theme = dark ? 'dark' : 'light';
  const meta = document.querySelector('meta[name="theme-color"]');
  if (meta) meta.content = dark ? '#131d2c' : '#f3f6fa';
  android?.setDarkMode?.(dark || (!state.activeDocId && state.tab === 'terminal'));
}

function applyOrientation() {
  state.landscape = detectLandscape();
  app.classList.toggle('landscape', state.landscape);
  android?.setImmersive?.(
    state.landscape && (Boolean(state.activeDocId) || (state.tab === 'terminal' && state.termImmersive)),
  );
}

// === Sheet Controller ===
function closeSheet() {
  overlayEl.hidden = true;
  overlayEl.classList.remove('centerModal');
  overlayEl.innerHTML = '';
  state.sheetDismiss = null;
  state.sheetDismissable = true;
}

function openSheet(titleHtml, bodyHtml, opts = {}) {
  const dismissable = opts.dismissable !== false;
  state.sheetDismissable = dismissable;
  state.sheetDismiss = opts.onDismiss || null;
  overlayEl.classList.toggle('centerModal', Boolean(opts.center));
  if (opts.center) {
    overlayEl.innerHTML = `
      <div class="dialogCard ${opts.className || ''}">
        ${titleHtml ? `<div class="sheetHeader"><div class="sheetTitle">${titleHtml}</div>${dismissable ? `<button type="button" class="sheetClose" id="sheetCloseBtn" aria-label="关闭">${icon('close', 16)}</button>` : ''}</div>` : ''}
        ${bodyHtml}
      </div>
    `;
  } else {
    overlayEl.innerHTML = `
      <div class="sheet ${opts.className || ''}">
        <div class="sheetHandle"></div>
        <div class="sheetHeader">
          <div class="sheetTitle">${titleHtml}</div>
          ${dismissable ? `<button type="button" class="sheetClose" id="sheetCloseBtn" aria-label="关闭">${icon('close', 16)}</button>` : ''}
        </div>
        ${bodyHtml}
      </div>
    `;
  }
  overlayEl.hidden = false;
  const x = $('#sheetCloseBtn');
  if (x) {
    x.onclick = () => {
      if (state.sheetDismiss && state.sheetDismiss() === false) return;
      closeSheet();
    };
  }
}

overlayEl.addEventListener('click', (e) => {
  if (e.target === overlayEl && state.sheetDismissable) {
    if (state.sheetDismiss && state.sheetDismiss() === false) return;
    closeSheet();
  }
});

// === Updater ===
const updater = createUpdater({
  app,
  openSheet,
  closeSheet,
  canOffer: () => overlayEl.hidden && !state.activeDocId && state.tab === 'connect',
  icon,
  esc,
  toast,
});

// === Backend Event Listener ===
let unlistenBackend = null;
async function initBackendEvents() {
  if (!tauriEvent?.listen) return;
  unlistenBackend = await tauriEvent.listen('lv-event', ({ payload }) => {
    if (!payload || typeof payload !== 'object') return;
    switch (payload.type) {
      case 'connection-progress':
        state.busyText = payload.message || '';
        toast(state.busyText);
        break;
      case 'host-key-verify':
        showHostKeySheet(payload);
        break;
      case 'ssh-disconnected':
        if (state.sshConnected) {
          state.sshConnected = null;
          state.remoteEntries = [];
          for (const d of state.openDocs) {
            if (d.remote) d.following = false;
          }
          toast(payload.message || 'SSH 已断开');
          render();
        }
        break;
      case 'doc-progress':
        if (payload.size > 0) {
          const pct = Math.min(100, Math.round((payload.bytes / payload.size) * 100));
          toast(`正在加载 ${payload.name} (${pct}%)`);
        }
        break;
      case 'doc-updated': {
        const doc = state.openDocs.find((d) => d.id === payload.id);
        if (doc) {
          doc.lines = payload.lines;
          doc.size = payload.size;
          if (state.activeDocId === doc.id && !doc.filterToken) {
            const pageSize = 200;
            doc.pageStart = Math.max(0, doc.lines - pageSize);
            void loadLogPage(doc);
          }
        }
        break;
      }
      case 'term-data': {
        const t = state.termSessions.find((s) => s.id === payload.termId);
        if (t && payload.message) {
          t.text += payload.message;
          if (t.text.length > 120000) t.text = t.text.slice(-100000);
          if (!state.activeDocId && state.tab === 'terminal' && state.activeTermId === t.id) {
            const sc = $('#termScreen');
            if (sc) {
              sc.innerHTML = ansiToHtml(t.text);
              sc.scrollTop = sc.scrollHeight;
            }
          }
        }
        break;
      }
      case 'term-status': {
        const t = state.termSessions.find((s) => s.id === payload.termId);
        if (t) {
          t.online = Boolean(payload.online);
          if (payload.connectionId) t.connectionId = payload.connectionId;
          if (payload.message) {
            t.text += `\r\n[${payload.message}]\r\n`;
          }
          if (!state.activeDocId && state.tab === 'terminal') render();
        }
        break;
      }
      case 'term-notice': {
        const t = state.termSessions.find((s) => s.id === payload.termId);
        if (t && payload.message) {
          t.text += `\r\n[${payload.message}]\r\n`;
          if (!state.activeDocId && state.tab === 'terminal' && state.activeTermId === t.id) {
            const sc = $('#termScreen');
            if (sc) {
              sc.innerHTML = ansiToHtml(t.text);
              sc.scrollTop = sc.scrollHeight;
            }
          }
        }
        break;
      }
      default:
        break;
    }
  });
}

function showHostKeySheet(info) {
  const title = info.changed ? `${esc(info.role)}指纹冲突` : `确认${esc(info.role)}指纹`;
  openSheet(
    `<span class="sheetMark">${icon('warning', 18)}</span><span>${title}</span>`,
    `
      <p class="sheetMsg">主机 <b>${esc(info.identity)}</b> ${
        info.changed ? '指纹与已保存记录不一致，请核对：' : '首次连接，请核对 SHA-256 指纹：'
      }</p>
      ${info.oldFingerprint ? `<div class="fpBox">旧指纹：${esc(info.oldFingerprint)}</div>` : ''}
      <div class="fpBox">新指纹：${esc(info.fingerprint)}</div>
      <div class="sheetActions">
        <button type="button" class="btnSecondary" id="hkReject">拒绝连接</button>
        <button type="button" class="btnPrimary" id="hkAccept">${info.changed ? '替换并连接' : '信任并连接'}</button>
      </div>
    `,
    {
      onDismiss: () => {
        invoke('ssh_respond_host_key', { requestId: info.requestId, accepted: false }).catch(() => {});
      },
    },
  );
  $('#hkReject').onclick = () => {
    invoke('ssh_respond_host_key', { requestId: info.requestId, accepted: false }).catch(() => {});
    closeSheet();
  };
  $('#hkAccept').onclick = () => {
    invoke('ssh_respond_host_key', { requestId: info.requestId, accepted: true }).catch(() => {});
    closeSheet();
  };
}

// === Document Actions ===
async function loadLogPage(doc) {
  try {
    const res = await invoke('doc_page', {
      id: doc.id,
      start: doc.pageStart || 0,
      count: 200,
      filterToken: doc.filterToken || null,
    });
    doc.rows = res.rows || [];
    doc.totalRows = res.total || 0;
    if (state.activeDocId === doc.id) render();
  } catch (err) {
    toast(err.message);
  }
}

async function loadPcapPage(doc) {
  try {
    const options = { offset: doc.pcapOffset || 0, limit: 120 };
    if (doc.pcapProto && doc.pcapProto !== 'ALL') options.protocol = doc.pcapProto;
    if (doc.pcapIssueOnly) options.issue = 'any';
    doc.pcapData = await invoke('doc_pcap_read', { id: doc.id, options });
    if (state.activeDocId === doc.id) render();
  } catch (err) {
    toast(err.message);
  }
}

async function loadSqlitePage(doc) {
  try {
    const res = await invoke('doc_sqlite_read', {
      id: doc.id,
      table: doc.sqlTable || null,
      offset: doc.sqlOffset || 0,
      search: doc.sqlQuery ? { field: '__all__', query: doc.sqlQuery, mode: 'contains' } : null,
    });
    doc.sqlData = res;
    if (!doc.sqlTable && res.tables?.length) {
      doc.sqlTable = res.tables[0].name;
      return loadSqlitePage(doc);
    }
    if (state.activeDocId === doc.id) render();
  } catch (err) {
    toast(err.message);
  }
}

async function attachDocSummary(summary) {
  const doc = {
    ...summary,
    pageStart: 0,
    rows: [],
    totalRows: summary.lines || 0,
    searchQuery: '',
    searchRegex: false,
    filterToken: '',
    filterCount: 0,
    matches: [],
    pcapProto: 'ALL',
    pcapIssueOnly: false,
    pcapOffset: 0,
    pcapData: null,
    pcapExpanded: 0,
    pcapDetail: null,
    sqlTable: '',
    sqlOffset: 0,
    sqlQuery: '',
    sqlData: null,
  };
  state.openDocs.push(doc);
  state.activeDocId = doc.id;
  render();
  if (doc.kind === 'log') await loadLogPage(doc);
  else if (doc.kind === 'pcap') await loadPcapPage(doc);
  else if (doc.kind === 'sqlite') await loadSqlitePage(doc);
}

async function closeDoc(id) {
  const idx = state.openDocs.findIndex((d) => d.id === id);
  if (idx < 0) return;
  const removed = state.openDocs.splice(idx, 1)[0];
  await invoke('doc_close', { id }).catch(() => {});
  if (state.activeDocId === id) {
    const next = state.openDocs[idx] || state.openDocs[idx - 1] || null;
    state.activeDocId = next ? next.id : null;
  }
  toast(`已关闭：${removed.name}`);
  render();
}

async function refreshRemoteDir(dir = state.remotePath) {
  try {
    const res = await invoke('sftp_list', { directory: dir });
    state.remotePath = res.path || dir;
    state.remoteEntries = res.entries || [];
    render();
  } catch (err) {
    toast(err.message);
  }
}

async function refreshCachedFiles() {
  try {
    state.cachedFiles = await invoke('doc_list_cached');
    render();
  } catch (err) {
    toast(err.message);
  }
}

async function handleImportLocalFile() {
  const picked = await pickLocalFile('*/*');
  if (!picked) return;
  if (picked.error) {
    toast(picked.error);
    return;
  }
  try {
    toast(`正在导入 ${picked.name}…`);
    const res = await invoke('doc_open_local_base64', {
      name: picked.name,
      dataBase64: picked.base64,
    });
    await refreshCachedFiles();
    if (res.extracted) {
      toast(`已解压 ${res.archive}（${res.paths?.length || 0} 个文件）`);
      state.tab = 'files';
      state.fileTab = 'local';
      render();
    } else {
      await attachDocSummary(res);
    }
  } catch (err) {
    toast(err.message);
  }
}

async function handleImportDesktopConfig() {
  const picked = await pickLocalFile('application/json');
  if (!picked) return;
  if (picked.error) {
    toast(picked.error);
    return;
  }
  try {
    const text = decodeBase64Utf8(picked.base64);
    const parsed = parseDesktopConfig(text);
    const mergeByName = (cur, inc) => {
      const seen = new Set(cur.map((x) => x.name));
      for (const item of inc) {
        if (!seen.has(item.name)) {
          cur.push(item);
          seen.add(item.name);
        }
      }
    };
    mergeByName(store.jumpProfiles, parsed.jumpProfiles);
    mergeByName(store.sshProfiles, parsed.sshProfiles);
    mergeByName(store.telnetNodes, parsed.telnetNodes);
    mergeByName(store.webNodes, parsed.webNodes);
    saveKey(store, 'jumpProfiles');
    saveKey(store, 'sshProfiles');
    saveKey(store, 'telnetNodes');
    saveKey(store, 'webNodes');
    const total =
      parsed.jumpProfiles.length +
      parsed.sshProfiles.length +
      parsed.telnetNodes.length +
      parsed.webNodes.length;
    toast(`已导入 ${total} 条桌面端节点配置`);
    render();
  } catch (err) {
    toast(err.message);
  }
}

async function handleImportCommandGroups() {
  const picked = await pickLocalFile('application/json');
  if (!picked) return;
  if (picked.error) {
    toast(picked.error);
    return;
  }
  try {
    const groups = parseCommandGroupsJson(decodeBase64Utf8(picked.base64));
    store.cmdGroups.push(...groups);
    saveKey(store, 'cmdGroups');
    if (groups[0]?.id) {
      store.prefs.activeCmdCat = groups[0].id;
      saveKey(store, 'prefs');
    }
    toast(`已导入 ${groups.length} 个常用命令分组`);
    render();
  } catch (err) {
    toast(err.message);
  }
}

// === SSH / Telnet / Web Connect Flows ===
async function performSshConnect(profile, cfg, { jumpToFiles = true } = {}) {
  const hostCheck = cfg.jump?.enabled ? cfg.jump.host : cfg.host;
  const okLan = await ensureHostAccess(hostCheck);
  if (!okLan) {
    toast('未获得局域网访问权限');
    return false;
  }
  toast(`正在连接 ${profile.name}…`);
  try {
    const res = await invoke('ssh_connect', { config: cfg });
    state.sshConnected = res;
    state.lastSshConfig = { profile, cfg };
    state.remotePath = store.favPaths[0] || res.home || '/';
    toast(`已连接 ${res.name}`);
    if (jumpToFiles) {
      state.tab = 'files';
      state.fileTab = 'remote';
      render();
      await refreshRemoteDir(state.remotePath);
    } else {
      render();
    }
    return true;
  } catch (err) {
    toast(err.message);
    return false;
  }
}

async function connectSshProfile(profile, forcePrompt = false) {
  const jump = profile.jumpName
    ? store.jumpProfiles.find((j) => j.name === profile.jumpName)
    : null;
  const savedTarget = loadSecret(sshSecretKey(profile.name));
  const savedJump = jump ? loadSecret(jumpSecretKey(jump.name)) : '';
  const canAuto =
    !forcePrompt &&
    profile.auth !== 'key' &&
    Boolean(savedTarget) &&
    (!jump || (jump.auth !== 'key' && Boolean(savedJump)));

  if (canAuto) {
    const cfg = {
      name: profile.name,
      host: profile.host,
      port: Number(profile.port || 22),
      username: profile.username,
      auth: 'password',
      password: savedTarget,
      keyPem: '',
      passphrase: '',
      jump: jump
        ? {
            enabled: true,
            host: jump.host,
            port: Number(jump.port || 22),
            username: jump.username,
            auth: 'password',
            password: savedJump,
            keyPem: '',
            passphrase: '',
          }
        : null,
    };
    const ok = await performSshConnect(profile, cfg);
    if (!ok) openSshConnectSheet(profile);
    return;
  }
  openSshConnectSheet(profile);
}

function openSshConnectSheet(profile) {
  const jump = profile.jumpName
    ? store.jumpProfiles.find((j) => j.name === profile.jumpName)
    : null;
  const hasSavedTarget = hasSecret(sshSecretKey(profile.name));
  const hasSavedJump = jump ? hasSecret(jumpSecretKey(jump.name)) : false;
  openSheet(
    `<span>连接 SSH · ${esc(profile.name)}</span>`,
    `
      <p class="sheetMsg">${esc(profile.username)}@${esc(profile.host)}:${profile.port}${
        jump ? ` · 经跳板 ${esc(jump.name)}` : ''
      }</p>
      ${
        profile.auth === 'key'
          ? `<div class="formRow"><label>目标主机私钥 PEM</label><textarea id="cnKey" placeholder="${hasSavedTarget ? '留空将使用已加密保存的私钥' : '-----BEGIN OPENSSH PRIVATE KEY-----'}"></textarea></div>
             <div class="formRow"><label>私钥口令（可选）</label><input type="password" id="cnPassphrase" /></div>`
          : `<div class="formRow"><label>目标主机密码</label><input type="password" id="cnPwd" autocomplete="current-password" placeholder="${hasSavedTarget ? '留空将使用已加密保存的密码' : '请输入密码'}" /></div>`
      }
      ${
        jump
          ? jump.auth === 'key'
            ? `<div class="formRow"><label>跳板机私钥 PEM (${esc(jump.name)})</label><textarea id="cnJumpKey" placeholder="${hasSavedJump ? '留空将使用已保存私钥' : ''}"></textarea></div>
               <div class="formRow"><label>跳板机私钥口令（可选）</label><input type="password" id="cnJumpPass" /></div>`
            : `<div class="formRow"><label>跳板机密码 (${esc(jump.name)})</label><input type="password" id="cnJumpPwd" placeholder="${hasSavedJump ? '留空将使用已保存密码' : '请输入跳板机密码'}" /></div>`
          : ''
      }
      <label class="checkRow"><input type="checkbox" id="cnRemember" checked /> 加密记住凭据（本机 KeyStore，不导出）</label>
      <div class="sheetActions">
        <button type="button" class="btnSecondary" id="cnCancel">取消</button>
        <button type="button" class="btnPrimary" id="cnGo">连接</button>
      </div>
    `,
  );
  $('#cnCancel').onclick = closeSheet;
  $('#cnGo').onclick = async () => {
    const remember = Boolean($('#cnRemember')?.checked);
    const enteredTarget = profile.auth === 'key' ? $('#cnKey')?.value || '' : $('#cnPwd')?.value || '';
    const targetSecret = enteredTarget || loadSecret(sshSecretKey(profile.name));
    const enteredJump = jump
      ? jump.auth === 'key'
        ? $('#cnJumpKey')?.value || ''
        : $('#cnJumpPwd')?.value || ''
      : '';
    const jumpSecret = jump ? enteredJump || loadSecret(jumpSecretKey(jump.name)) : '';

    const cfg = {
      name: profile.name,
      host: profile.host,
      port: Number(profile.port || 22),
      username: profile.username,
      auth: profile.auth || 'password',
      password: profile.auth === 'key' ? '' : targetSecret,
      keyPem: profile.auth === 'key' ? targetSecret : '',
      passphrase: $('#cnPassphrase')?.value || '',
      jump: jump
        ? {
            enabled: true,
            host: jump.host,
            port: Number(jump.port || 22),
            username: jump.username,
            auth: jump.auth || 'password',
            password: jump.auth === 'key' ? '' : jumpSecret,
            keyPem: jump.auth === 'key' ? jumpSecret : '',
            passphrase: $('#cnJumpPass')?.value || '',
          }
        : null,
    };
    closeSheet();
    const ok = await performSshConnect(profile, cfg);
    if (ok && remember) {
      if (enteredTarget) saveSecret(sshSecretKey(profile.name), enteredTarget);
      if (jump && enteredJump) saveSecret(jumpSecretKey(jump.name), enteredJump);
      render();
    }
  };
}

function openDisconnectSshSheet() {
  if (!state.sshConnected) return;
  openSheet(
    `<span>断开 SSH 连接</span>`,
    `
      <p class="sheetMsg">当前已连接 <b>${esc(state.sshConnected.name)}</b>。断开后将停止远程实时跟踪，已打开的 SSH 终端将标记为断开（可随时重连）。</p>
      <div class="sheetActions">
        <button type="button" class="btnSecondary" id="dcNo">保留连接</button>
        <button type="button" class="btnDanger" id="dcYes">确认断开</button>
      </div>
    `,
  );
  $('#dcNo').onclick = closeSheet;
  $('#dcYes').onclick = async () => {
    closeSheet();
    await invoke('ssh_disconnect').catch(() => {});
    state.sshConnected = null;
    state.remoteEntries = [];
    for (const t of state.termSessions) {
      if (t.protocol === 'ssh') {
        t.online = false;
        t.text += '\r\n[SSH 连接已断开]\r\n';
      }
    }
    render();
    toast('已断开 SSH 连接');
  };
}

async function openSshTerminal() {
  if (!state.sshConnected) {
    toast('请先连接 SSH 节点');
    return;
  }
  try {
    const res = await invoke('term_open_ssh', {
      title: `SSH·${state.sshConnected.name}`,
      cols: state.landscape ? 100 : 60,
      rows: state.landscape ? 22 : 28,
    });
    state.termSessions.push({
      id: res.id,
      protocol: 'ssh',
      title: res.title,
      online: true,
      text: `[SSH PTY 已连接 · ${state.sshConnected.name}]\r\n`,
      reconnectMeta: {
        sshName: state.sshConnected.name,
        lastSshConfig: state.lastSshConfig,
      },
    });
    state.activeTermId = res.id;
    state.tab = 'terminal';
    state.activeDocId = null;
    render();
  } catch (err) {
    toast(err.message);
  }
}

async function connectTelnetNode(node) {
  const okLan = await ensureHostAccess(node.host);
  if (!okLan) {
    toast('未获得局域网访问权限');
    return;
  }
  toast(`正在连接 Telnet ${node.host}:${node.port}…`);
  try {
    const res = await invoke('term_open_telnet', {
      host: node.host,
      port: Number(node.port || 23),
      title: `Telnet·${node.name}`,
    });
    const session = {
      id: res.id,
      protocol: 'telnet',
      title: res.title,
      online: true,
      text: `[Telnet ${node.host}:${node.port} 已连接]\r\n`,
      keepaliveInterval: node.keepaliveInterval || 0,
      keepaliveText: node.keepaliveText || '',
      reconnectMeta: {
        host: node.host,
        port: Number(node.port || 23),
        title: `Telnet·${node.name}`,
        keepaliveInterval: node.keepaliveInterval || 0,
        keepaliveText: node.keepaliveText || '',
      },
    };
    state.termSessions.push(session);
    if (session.keepaliveInterval >= 5 && session.keepaliveText) {
      await invoke('term_set_keepalive', {
        id: res.id,
        enabled: true,
        intervalSecs: session.keepaliveInterval,
        payload: session.keepaliveText,
      }).catch(() => {});
    }
    state.activeTermId = res.id;
    state.tab = 'terminal';
    state.activeDocId = null;
    render();
  } catch (err) {
    toast(err.message);
  }
}

function openWebTelnetLoginSheet(node) {
  let devices = [];
  let loggedIn = false;
  let selectedDevice = '';
  let currentUser = node.username || store.presetUsers[node.address] || '';
  let currentPwd = currentUser ? loadSecret(webSecretKey(node.address, currentUser)) : '';

  async function doWebLogin(userVal, pwdVal, remember, silent = false) {
    try {
      const host = new URL(node.address.includes('://') ? node.address : `http://${node.address}`).hostname;
      if (!(await ensureHostAccess(host))) {
        toast('未获得局域网访问权限');
        return false;
      }
    } catch {
      // validate in backend
    }
    try {
      toast(silent ? `正在自动登录 ${node.name}…` : '正在登录 Web Telnet…');
      await invoke('web_telnet_login_cmd', {
        address: node.address,
        username: userVal,
        password: pwdVal,
      });
      currentUser = userVal;
      currentPwd = pwdVal;
      if (node.preset) {
        store.presetUsers[node.address] = userVal;
        saveKey(store, 'presetUsers');
      }
      if (remember) saveSecret(webSecretKey(node.address, userVal), pwdVal);
      loggedIn = true;
      toast('登录成功，请搜索目标设备');
      renderWebBody();
      return true;
    } catch (err) {
      toast(err.message);
      return false;
    }
  }

  function renderWebBody() {
    const savedPwdExists = Boolean(currentUser && hasSecret(webSecretKey(node.address, currentUser)));
    openSheet(
      `<span>Web Telnet · ${esc(node.name)}</span>`,
      `
        <p class="sheetMsg">${esc(node.address)}${!node.preset && currentUser ? ` · 账号 ${esc(currentUser)}` : ''}</p>
        ${
          !loggedIn
            ? `
            ${
              node.preset || !node.username
                ? `<div class="formRow"><label>用户名（登录成功后自动记住）</label><input id="wtUser" value="${esc(currentUser)}" autocomplete="username" placeholder="请输入平台账号" /></div>`
                : ''
            }
            <div class="formRow"><label>登录密码</label><input type="password" id="wtPwd" autocomplete="current-password" placeholder="${savedPwdExists ? '留空将使用已加密保存的密码' : '请输入密码'}" /></div>
            <label class="checkRow"><input type="checkbox" id="wtRemember" checked /> 加密记住密码（本机 KeyStore，下次自动登录）</label>
            <div class="sheetActions">
              ${savedPwdExists ? `<button type="button" class="btnSecondary" id="wtForget">清除密码</button>` : `<button type="button" class="btnSecondary" id="wtCancel">取消</button>`}
              <button type="button" class="btnPrimary" id="wtLogin">登录平台</button>
            </div>
          `
            : `
            <div style="display:flex;align-items:center;justify-content:space-between;font-size:12px;">
              <span class="muted">已登录：<b>${esc(currentUser)}</b></span>
              <button type="button" class="miniLink" id="wtSwitchUser">切换账号 / 改密码</button>
            </div>
            <div class="searchBar">
              <input id="wtKeyword" placeholder="输入设备编号或名称搜索…" />
              <button type="button" class="pillBtn soft" id="wtSearchBtn">搜索</button>
            </div>
            <div class="fileList" style="max-height:210px;overflow-y:auto;">
              ${
                devices.length
                  ? devices
                      .map(
                        (d) => `
                  <div class="fileRow" data-dev="${esc(d.number)}" data-devname="${esc(d.name || d.number)}">
                    <span class="fileBadge ${d.online ? 'fb-pcap' : 'fb-log'}">${d.online ? '在线' : '离线'}</span>
                    <div class="fileMeta">
                      <div class="fileName">${esc(d.name || d.number)}</div>
                      <div class="fileSub">编号：${esc(d.number)}</div>
                    </div>
                    <span class="pillBtn ${selectedDevice === d.number ? '' : 'soft'}">连接</span>
                  </div>
                `,
                      )
                      .join('')
                  : `<div style="padding:18px;text-align:center;" class="muted">请输入关键字搜索设备</div>`
              }
            </div>
          `
        }
      `,
    );

    const c = $('#wtCancel');
    if (c) c.onclick = closeSheet;
    const fg = $('#wtForget');
    if (fg) {
      fg.onclick = () => {
        if (currentUser) deleteSecret(webSecretKey(node.address, currentUser));
        currentPwd = '';
        toast('已清除本机保存的密码');
        renderWebBody();
      };
    }
    const loginBtn = $('#wtLogin');
    if (loginBtn) {
      loginBtn.onclick = async () => {
        const userVal = ($('#wtUser') ? $('#wtUser').value : currentUser).trim();
        const enteredPwd = $('#wtPwd').value || '';
        const pwdVal = enteredPwd || loadSecret(webSecretKey(node.address, userVal));
        if (!userVal) return toast('请输入用户名');
        if (!pwdVal) return toast('请输入登录密码');
        const remember = Boolean($('#wtRemember')?.checked);
        await doWebLogin(userVal, pwdVal, remember, false);
      };
    }
    const sw = $('#wtSwitchUser');
    if (sw) {
      sw.onclick = () => {
        loggedIn = false;
        renderWebBody();
      };
    }
    const sBtn = $('#wtSearchBtn');
    if (sBtn) {
      sBtn.onclick = async () => {
        try {
          devices = await invoke('web_telnet_search_devices_cmd', {
            address: node.address,
            keyword: $('#wtKeyword').value || '',
          });
          renderWebBody();
        } catch (err) {
          toast(err.message);
        }
      };
    }
    overlayEl.querySelectorAll('[data-dev]').forEach((row) => {
      row.onclick = async () => {
        const dev = row.getAttribute('data-dev');
        const devName = row.getAttribute('data-devname');
        selectedDevice = dev;
        closeSheet();
        toast(`正在连接设备 ${devName}…`);
        try {
          const res = await invoke('term_open_web_telnet', {
            address: node.address,
            device: dev,
            title: `Web·${devName}`,
          });
          state.termSessions.push({
            id: res.id,
            protocol: 'web',
            title: res.title,
            online: true,
            connectionId: '',
            periodic40: false,
            text: `[Web Telnet · ${devName} 已连接]\r\n`,
            reconnectMeta: {
              address: node.address,
              device: dev,
              devName,
              username: currentUser,
              password: currentPwd,
            },
          });
          state.activeTermId = res.id;
          state.tab = 'terminal';
          state.activeDocId = null;
          render();
        } catch (err) {
          toast(err.message);
        }
      };
    });
  }

  if (currentUser && currentPwd) {
    void doWebLogin(currentUser, currentPwd, true, true).then((ok) => {
      if (!ok) renderWebBody();
    });
  } else {
    renderWebBody();
  }
}

async function reconnectTerminal(session) {
  if (!session || session.reconnecting) return;
  const meta = session.reconnectMeta;
  if (!meta) return toast('当前会话不支持原地重连，请从连接页重新打开');
  session.reconnecting = true;
  render();
  toast(`正在重连 ${session.title}…`);
  try {
    await invoke('term_close', { id: session.id }).catch(() => {});
    if (session.protocol === 'web') {
      let res;
      try {
        res = await invoke('term_open_web_telnet', {
          address: meta.address,
          device: meta.device,
          title: session.title,
        });
      } catch (firstErr) {
        const pwd = meta.password || (meta.username ? loadSecret(webSecretKey(meta.address, meta.username)) : '');
        if (!meta.username || !pwd) throw firstErr;
        await invoke('web_telnet_login_cmd', {
          address: meta.address,
          username: meta.username,
          password: pwd,
        });
        res = await invoke('term_open_web_telnet', {
          address: meta.address,
          device: meta.device,
          title: session.title,
        });
      }
      const oldId = session.id;
      session.id = res.id;
      if (state.activeTermId === oldId) state.activeTermId = res.id;
      session.online = true;
      session.connectionId = '';
      session.periodic40 = false;
      session.text += `\r\n[已重新连接 · ${meta.devName || meta.device}]\r\n`;
      toast(`已重连 ${session.title}`);
    } else if (session.protocol === 'telnet') {
      const okLan = await ensureHostAccess(meta.host);
      if (!okLan) throw new Error('未获得局域网访问权限');
      const res = await invoke('term_open_telnet', {
        host: meta.host,
        port: meta.port,
        title: session.title,
      });
      const oldId = session.id;
      session.id = res.id;
      if (state.activeTermId === oldId) state.activeTermId = res.id;
      session.online = true;
      if (meta.keepaliveInterval >= 5 && meta.keepaliveText) {
        await invoke('term_set_keepalive', {
          id: res.id,
          enabled: true,
          intervalSecs: meta.keepaliveInterval,
          payload: meta.keepaliveText,
        }).catch(() => {});
      }
      session.text += `\r\n[已重新连接 · ${meta.host}:${meta.port}]\r\n`;
      toast(`已重连 ${session.title}`);
    } else if (session.protocol === 'ssh') {
      if (!state.sshConnected) {
        const last = meta.lastSshConfig || state.lastSshConfig;
        if (!last) throw new Error('SSH 底层已断开，请先在连接页重新连接');
        const ok = await performSshConnect(last.profile, last.cfg, { jumpToFiles: false });
        if (!ok) throw new Error('SSH 底层重连失败');
      }
      const res = await invoke('term_open_ssh', {
        title: session.title,
        cols: state.landscape ? 100 : 60,
        rows: state.landscape ? 22 : 28,
      });
      const oldId = session.id;
      session.id = res.id;
      if (state.activeTermId === oldId) state.activeTermId = res.id;
      session.online = true;
      session.text += `\r\n[SSH PTY 已重新连接]\r\n`;
      toast(`已重连 ${session.title}`);
    }
  } catch (err) {
    session.online = false;
    session.text += `\r\n[重连失败：${err.message}]\r\n`;
    toast(`重连失败：${err.message}`);
  } finally {
    session.reconnecting = false;
    render();
  }
}

// === Node Editors ===
function openNodeEditor(proto, existing = null) {
  if (proto === 'jump') {
    const saved = existing ? hasSecret(jumpSecretKey(existing.name)) : false;
    openSheet(
      `<span>${existing ? '编辑跳板机' : '新增跳板机'}</span>`,
      `
        <div class="formRow"><label>名称</label><input id="edName" value="${esc(existing?.name || '')}" placeholder="如：跳板-长沙中心" /></div>
        <div class="formGrid2">
          <div class="formRow"><label>主机</label><input id="edHost" value="${esc(existing?.host || '')}" /></div>
          <div class="formRow"><label>端口</label><input id="edPort" type="number" value="${existing?.port || 22}" /></div>
        </div>
        <div class="formGrid2">
          <div class="formRow"><label>用户名</label><input id="edUser" value="${esc(existing?.username || 'root')}" /></div>
          <div class="formRow"><label>认证方式</label><select id="edAuth"><option value="password" ${existing?.auth !== 'key' ? 'selected' : ''}>密码</option><option value="key" ${existing?.auth === 'key' ? 'selected' : ''}>私钥</option></select></div>
        </div>
        <div class="formRow"><label>密码（可选，加密保存于本机 KeyStore）</label><input type="password" id="edSecret" placeholder="${saved ? '已加密保存（留空保持不变）' : '输入密码以记住'}" /></div>
        ${saved ? `<button type="button" class="miniLink" id="edClrSecret" style="align-self:flex-start;color:var(--bad);">清除已保存密码</button>` : ''}
        <div class="sheetActions">
          ${existing ? `<button type="button" class="btnDanger" id="edDel">删除</button>` : `<button type="button" class="btnSecondary" id="edCancel">取消</button>`}
          <button type="button" class="btnPrimary" id="edSave">保存</button>
        </div>
      `,
    );
    if ($('#edCancel')) $('#edCancel').onclick = closeSheet;
    if ($('#edClrSecret')) {
      $('#edClrSecret').onclick = () => {
        deleteSecret(jumpSecretKey(existing.name));
        toast('已清除跳板机保存的密码');
        openNodeEditor('jump', existing);
      };
    }
    if ($('#edDel')) {
      $('#edDel').onclick = () => {
        deleteSecret(jumpSecretKey(existing.name));
        store.jumpProfiles = store.jumpProfiles.filter((j) => j.name !== existing.name);
        saveKey(store, 'jumpProfiles');
        closeSheet();
        render();
        toast('已删除跳板机');
      };
    }
    $('#edSave').onclick = () => {
      const item = {
        name: $('#edName').value.trim(),
        enabled: true,
        host: $('#edHost').value.trim(),
        port: Number($('#edPort').value || 22),
        username: $('#edUser').value.trim(),
        auth: $('#edAuth').value,
      };
      if (!item.name || !item.host || !item.username) return toast('请填写完整名称、主机和用户名');
      const entered = $('#edSecret')?.value || '';
      if (existing && existing.name !== item.name && hasSecret(jumpSecretKey(existing.name))) {
        const prev = loadSecret(jumpSecretKey(existing.name));
        deleteSecret(jumpSecretKey(existing.name));
        if (!entered && prev) saveSecret(jumpSecretKey(item.name), prev);
      }
      if (entered) saveSecret(jumpSecretKey(item.name), entered);
      if (existing) {
        const i = store.jumpProfiles.findIndex((j) => j.name === existing.name);
        if (i >= 0) store.jumpProfiles[i] = item;
      } else {
        store.jumpProfiles.push(item);
      }
      saveKey(store, 'jumpProfiles');
      closeSheet();
      render();
      toast('跳板机已保存');
    };
    return;
  }

  if (proto === 'ssh') {
    const saved = existing ? hasSecret(sshSecretKey(existing.name)) : false;
    openSheet(
      `<span>${existing ? '编辑 SSH 节点' : '新增 SSH 节点'}</span>`,
      `
        <div class="formRow"><label>节点名称</label><input id="edName" value="${esc(existing?.name || '')}" placeholder="如：现场网关-01" /></div>
        <div class="formGrid2">
          <div class="formRow"><label>主机地址</label><input id="edHost" value="${esc(existing?.host || '')}" placeholder="192.168.x.x" /></div>
          <div class="formRow"><label>端口</label><input id="edPort" type="number" value="${existing?.port || 22}" /></div>
        </div>
        <div class="formGrid2">
          <div class="formRow"><label>用户名</label><input id="edUser" value="${esc(existing?.username || 'root')}" /></div>
          <div class="formRow"><label>认证方式</label><select id="edAuth"><option value="password" ${existing?.auth !== 'key' ? 'selected' : ''}>密码</option><option value="key" ${existing?.auth === 'key' ? 'selected' : ''}>私钥 PEM</option></select></div>
        </div>
        <div class="formRow"><label>密码（可选，通过 Android KeyStore 加密保存）</label><input type="password" id="edSecret" placeholder="${saved ? '已加密保存（留空保持不变）' : '输入密码后下次点击连接直接登录'}" /></div>
        ${saved ? `<button type="button" class="miniLink" id="edClrSecret" style="align-self:flex-start;color:var(--bad);">清除已保存密码</button>` : ''}
        <div class="formRow"><label>跳板机（可选）</label>
          <select id="edJump">
            <option value="">直连（不使用跳板机）</option>
            ${store.jumpProfiles.map((j) => `<option value="${esc(j.name)}" ${existing?.jumpName === j.name ? 'selected' : ''}>${esc(j.name)} (${esc(j.host)}:${j.port})</option>`).join('')}
          </select>
        </div>
        <div class="sheetActions">
          ${existing ? `<button type="button" class="btnDanger" id="edDel">删除</button>` : `<button type="button" class="btnSecondary" id="edCancel">取消</button>`}
          <button type="button" class="btnPrimary" id="edSave">保存节点</button>
        </div>
      `,
    );
    if ($('#edCancel')) $('#edCancel').onclick = closeSheet;
    if ($('#edClrSecret')) {
      $('#edClrSecret').onclick = () => {
        deleteSecret(sshSecretKey(existing.name));
        toast('已清除本机保存的密码');
        openNodeEditor('ssh', existing);
      };
    }
    if ($('#edDel')) {
      $('#edDel').onclick = () => {
        deleteSecret(sshSecretKey(existing.name));
        store.sshProfiles = store.sshProfiles.filter((p) => p.name !== existing.name);
        saveKey(store, 'sshProfiles');
        closeSheet();
        render();
        toast('已删除 SSH 节点');
      };
    }
    $('#edSave').onclick = () => {
      const item = {
        name: $('#edName').value.trim(),
        host: $('#edHost').value.trim(),
        port: Number($('#edPort').value || 22),
        username: $('#edUser').value.trim(),
        auth: $('#edAuth').value,
        jumpName: $('#edJump').value,
      };
      if (!item.name || !item.host || !item.username) return toast('请填写完整名称、主机和用户名');
      const entered = $('#edSecret')?.value || '';
      if (existing && existing.name !== item.name && hasSecret(sshSecretKey(existing.name))) {
        const prev = loadSecret(sshSecretKey(existing.name));
        deleteSecret(sshSecretKey(existing.name));
        if (!entered && prev) saveSecret(sshSecretKey(item.name), prev);
      }
      if (entered) saveSecret(sshSecretKey(item.name), entered);
      if (existing) {
        const i = store.sshProfiles.findIndex((p) => p.name === existing.name);
        if (i >= 0) store.sshProfiles[i] = item;
      } else {
        store.sshProfiles.push(item);
      }
      saveKey(store, 'sshProfiles');
      closeSheet();
      render();
      toast(entered ? 'SSH 节点与加密密码已保存' : 'SSH 节点已保存');
    };
    return;
  }

  if (proto === 'telnet') {
    openSheet(
      `<span>${existing ? '编辑直连 Telnet' : '新增直连 Telnet'}</span>`,
      `
        <div class="formRow"><label>节点名称</label><input id="edName" value="${esc(existing?.name || '')}" /></div>
        <div class="formGrid2">
          <div class="formRow"><label>主机地址</label><input id="edHost" value="${esc(existing?.host || '')}" /></div>
          <div class="formRow"><label>端口</label><input id="edPort" type="number" value="${existing?.port || 23}" /></div>
        </div>
        <div class="formGrid2">
          <div class="formRow"><label>空闲保活内容（可选）</label><input id="edKaTxt" value="${esc(existing?.keepaliveText || '')}" placeholder="如：net-link 7" /></div>
          <div class="formRow"><label>间隔秒</label><input id="edKaSec" type="number" value="${existing?.keepaliveInterval || ''}" placeholder="30" /></div>
        </div>
        <div class="sheetActions">
          ${existing ? `<button type="button" class="btnDanger" id="edDel">删除</button>` : `<button type="button" class="btnSecondary" id="edCancel">取消</button>`}
          <button type="button" class="btnPrimary" id="edSave">保存节点</button>
        </div>
      `,
    );
    if ($('#edCancel')) $('#edCancel').onclick = closeSheet;
    if ($('#edDel')) {
      $('#edDel').onclick = () => {
        store.telnetNodes = store.telnetNodes.filter((n) => n.id !== existing.id);
        saveKey(store, 'telnetNodes');
        closeSheet();
        render();
        toast('已删除 Telnet 节点');
      };
    }
    $('#edSave').onclick = () => {
      const host = $('#edHost').value.trim();
      const port = Number($('#edPort').value || 23);
      if (!host) return toast('请填写主机地址');
      const item = {
        id: existing?.id || uid(),
        name: $('#edName').value.trim() || `${host}:${port}`,
        host,
        port,
        keepaliveInterval: Number($('#edKaSec').value || 0),
        keepaliveText: $('#edKaTxt').value.trim(),
      };
      if (existing) {
        const i = store.telnetNodes.findIndex((n) => n.id === existing.id);
        if (i >= 0) store.telnetNodes[i] = item;
      } else {
        store.telnetNodes.push(item);
      }
      saveKey(store, 'telnetNodes');
      closeSheet();
      render();
      toast('Telnet 节点已保存');
    };
    return;
  }

  // web telnet
  const savedWebPwd = existing ? hasSecret(webSecretKey(existing.address, existing.username)) : false;
  openSheet(
    `<span>${existing ? '编辑 Web Telnet 节点' : '新增 Web Telnet 节点'}</span>`,
    `
      <div class="formRow"><label>节点名称</label><input id="edName" value="${esc(existing?.name || '')}" /></div>
      <div class="formRow"><label>Web 服务地址</label><input id="edAddr" value="${esc(existing?.address || '')}" placeholder="http://192.168.20.7:9002" /></div>
      <div class="formRow"><label>用户名</label><input id="edUser" value="${esc(existing?.username || '')}" /></div>
      <div class="formRow"><label>密码（可选，加密保存于本机 KeyStore）</label><input type="password" id="edSecret" placeholder="${savedWebPwd ? '已加密保存（留空保持不变）' : '输入密码后点击连接直接自动登录'}" /></div>
      ${savedWebPwd ? `<button type="button" class="miniLink" id="edClrSecret" style="align-self:flex-start;color:var(--bad);">清除已保存密码</button>` : ''}
      <div class="sheetActions">
        ${existing ? `<button type="button" class="btnDanger" id="edDel">删除</button>` : `<button type="button" class="btnSecondary" id="edCancel">取消</button>`}
        <button type="button" class="btnPrimary" id="edSave">保存节点</button>
      </div>
    `,
  );
  if ($('#edCancel')) $('#edCancel').onclick = closeSheet;
  if ($('#edClrSecret')) {
    $('#edClrSecret').onclick = () => {
      deleteSecret(webSecretKey(existing.address, existing.username));
      toast('已清除本机保存的密码');
      openNodeEditor('web', existing);
    };
  }
  if ($('#edDel')) {
    $('#edDel').onclick = () => {
      deleteSecret(webSecretKey(existing.address, existing.username));
      store.webNodes = store.webNodes.filter((n) => n.id !== existing.id);
      saveKey(store, 'webNodes');
      closeSheet();
      render();
      toast('已删除 Web 节点');
    };
  }
  $('#edSave').onclick = () => {
    const address = $('#edAddr').value.trim();
    const username = $('#edUser').value.trim();
    if (!address || !username) return toast('请填写服务地址与用户名');
    const entered = $('#edSecret')?.value || '';
    if (existing) {
      const oldKey = webSecretKey(existing.address, existing.username);
      const newKey = webSecretKey(address, username);
      if (oldKey !== newKey && hasSecret(oldKey)) {
        const prev = loadSecret(oldKey);
        deleteSecret(oldKey);
        if (!entered && prev) saveSecret(newKey, prev);
      }
    }
    if (entered) saveSecret(webSecretKey(address, username), entered);
    const item = {
      id: existing?.id || uid(),
      name: $('#edName').value.trim() || address,
      address,
      username,
    };
    if (existing) {
      const i = store.webNodes.findIndex((n) => n.id === existing.id);
      if (i >= 0) store.webNodes[i] = item;
    } else {
      store.webNodes.push(item);
    }
    saveKey(store, 'webNodes');
    closeSheet();
    render();
    toast(entered ? 'Web 节点与加密密码已保存' : 'Web Telnet 节点已保存');
  };
}

// === Terminal Helpers ===
function closeTermSession(id, confirmed = false) {
  const sess = state.termSessions.find((s) => s.id === id);
  if (!sess) return;
  if (sess.online && !confirmed) {
    openSheet(
      `<span>关闭终端会话</span>`,
      `
        <p class="sheetMsg">会话 <b>${esc(sess.title)}</b> 仍在运行，关闭将断开远程终端连接。</p>
        <div class="sheetActions">
          <button type="button" class="btnSecondary" id="ctNo">保留</button>
          <button type="button" class="btnDanger" id="ctYes">断开并关闭</button>
        </div>
      `,
    );
    $('#ctNo').onclick = closeSheet;
    $('#ctYes').onclick = () => {
      closeSheet();
      closeTermSession(id, true);
    };
    return;
  }
  const idx = state.termSessions.findIndex((s) => s.id === id);
  state.termSessions.splice(idx, 1);
  invoke('term_close', { id }).catch(() => {});
  if (state.activeTermId === id) {
    const next = state.termSessions[idx] || state.termSessions[idx - 1] || null;
    state.activeTermId = next ? next.id : null;
  }
  toast(`已关闭终端：${sess.title}`);
  render();
}

function isLocalEchoEnabled(protocol) {
  const cfg = store.prefs.localEcho;
  if (cfg && typeof cfg === 'object' && protocol in cfg) return Boolean(cfg[protocol]);
  return protocol !== 'ssh';
}

function setLocalEchoEnabled(protocol, enabled) {
  if (!store.prefs.localEcho || typeof store.prefs.localEcho !== 'object') {
    store.prefs.localEcho = { ssh: false, telnet: true, web: true };
  }
  store.prefs.localEcho[protocol] = Boolean(enabled);
  saveKey(store, 'prefs');
}

function sendTermCommand(session, rawText, echoText = '') {
  if (echoText && isLocalEchoEnabled(session.protocol)) {
    session.text += `\x1b[36m> ${echoText}\x1b[0m\r\n`;
    if (session.text.length > 120000) session.text = session.text.slice(-100000);
    if (!state.activeDocId && state.tab === 'terminal' && state.activeTermId === session.id) {
      const sc = $('#termScreen');
      if (sc) {
        sc.innerHTML = ansiToHtml(session.text);
        sc.scrollTop = sc.scrollHeight;
      }
    }
  }
  invoke('term_write', { id: session.id, text: rawText }).catch((err) => toast(err.message));
}

function recordTermHistory(session, cmd) {
  const trimmed = String(cmd || '').trim();
  if (!trimmed) return;
  if (!Array.isArray(session.history)) session.history = [];
  if (session.history[session.history.length - 1] !== trimmed) {
    session.history.push(trimmed);
    if (session.history.length > 50) session.history.shift();
  }
  session.histIdx = session.history.length;
}

const DANGER_CMD_RULES = [
  /\breboot\b/i,
  /\bpoweroff\b/i,
  /\bshutdown\b/i,
  /\bhalt\b/i,
  /\brm\s+-[^\n]*r[^\n]*f|\brm\s+-[^\n]*f[^\n]*r/i,
  /\bmkfs(\.\w+)?\b/i,
];

function isDangerCmdGuardEnabled() {
  return store.prefs.dangerCmdGuard !== false;
}

function needsManualDangerConfirm(cmdText) {
  const norm = String(cmdText || '').trim().toLowerCase();
  if (!norm) return false;
  for (const g of store.cmdGroups) {
    for (const c of g.commands || []) {
      if (c && c.confirm && typeof c.text === 'string' && c.text.trim().toLowerCase() === norm) {
        return true;
      }
    }
  }
  if (!isDangerCmdGuardEnabled()) return false;
  return DANGER_CMD_RULES.some((re) => re.test(norm));
}

function openCommandConfirmDialog(session, cmdText, onConfirm) {
  openSheet(
    '',
    `
      <div class="confirmHead">
        <span class="confirmTitle">⚠ 确认发送</span>
        <span class="tagChip">${esc(session.title)}</span>
      </div>
      <div class="confirmCmd">${esc(cmdText)}</div>
      <div class="sheetActions">
        <button type="button" class="btnSecondary" id="ccNo">取消</button>
        <button type="button" class="btnDanger" id="ccYes">确认发送</button>
      </div>
    `,
    { center: true },
  );
  $('#ccNo').onclick = () => {
    closeSheet();
    toast('已取消发送');
  };
  $('#ccYes').onclick = () => {
    closeSheet();
    if (!session.online) {
      toast('当前会话已断开，请先重连');
      return;
    }
    onConfirm();
  };
}

function executeTermCommand(session, cmdText, opts = {}) {
  if (!session) return;
  if (!session.online) {
    void reconnectTerminal(session);
    return;
  }
  const doSend = () => {
    recordTermHistory(session, cmdText);
    sendTermCommand(session, cmdText + (session.protocol === 'ssh' ? '\r' : '\r\n'), cmdText);
    if (typeof opts.onSent === 'function') opts.onSent();
  };
  const mustConfirm = Boolean(opts.confirm) || needsManualDangerConfirm(cmdText);
  if (mustConfirm) {
    openCommandConfirmDialog(session, cmdText, doSend);
    return;
  }
  doSend();
}

function triggerTemplateCommand(session, cmdOrText) {
  const isObj = cmdOrText && typeof cmdOrText === 'object';
  const tmpl = isObj ? String(cmdOrText.text || '') : String(cmdOrText || '');
  const forceConfirm = Boolean(isObj && cmdOrText.confirm);
  const vars = commandVariables(tmpl);
  if (!vars.length) {
    executeTermCommand(session, tmpl, { confirm: forceConfirm });
    return;
  }
  openSheet(
    `<span>填写命令参数</span>`,
    `
      ${vars.map((v, i) => `<div class="formRow"><label>${esc(v)}</label><input data-var="${esc(v)}" id="v_${i}" /></div>`).join('')}
      <div class="sheetActions">
        <button type="button" class="btnSecondary" id="vrNo">取消</button>
        <button type="button" class="btnPrimary" id="vrSend">发送命令</button>
      </div>
    `,
  );
  $('#vrNo').onclick = closeSheet;
  $('#vrSend').onclick = () => {
    const vals = {};
    overlayEl.querySelectorAll('[data-var]').forEach((inp) => {
      vals[inp.getAttribute('data-var')] = inp.value;
    });
    try {
      const rendered = renderCommand(tmpl, vals);
      closeSheet();
      executeTermCommand(session, rendered, { confirm: forceConfirm });
    } catch (err) {
      toast(err.message);
    }
  };
}

function getActiveCmdGroupId() {
  const cur = store.prefs.activeCmdCat;
  if (cur === 'all') return 'all';
  if (store.cmdGroups.some((g) => g.id === cur)) return cur;
  return store.cmdGroups[0]?.id || 'all';
}

function getVisibleQuickCommands() {
  const activeId = getActiveCmdGroupId();
  if (activeId === 'all') {
    return store.cmdGroups.flatMap((g) => g.commands || []);
  }
  const g = store.cmdGroups.find((x) => x.id === activeId);
  return g ? g.commands || [] : [];
}

function openCategoryEditor(session, existing = null) {
  openSheet(
    `<span>${existing ? '重命名命令分类' : '新建命令分类'}</span>`,
    `
      <div class="formRow"><label>分类名称</label><input id="catNameInp" value="${esc(existing?.name || '')}" placeholder="如：GPS 调试 / 车载运维" /></div>
      <div class="sheetActions">
        <button type="button" class="btnSecondary" id="catNo">返回</button>
        <button type="button" class="btnPrimary" id="catOk">保存</button>
      </div>
    `,
  );
  $('#catNo').onclick = () => openQuickCommandSheet(session);
  $('#catOk').onclick = () => {
    const name = $('#catNameInp').value.trim().slice(0, 40);
    if (!name) return toast('请输入分类名称');
    if (existing) {
      existing.name = name;
      toast(`已重命名为「${name}」`);
    } else {
      const next = { id: uid(), name, commands: [] };
      store.cmdGroups.push(next);
      store.prefs.activeCmdCat = next.id;
      saveKey(store, 'prefs');
      toast(`已新建分类「${name}」`);
    }
    saveKey(store, 'cmdGroups');
    render();
    openQuickCommandSheet(session);
  };
}

function openQuickCommandEditor(session, group, existing = null) {
  if (!store.cmdGroups.length) {
    store.cmdGroups.push({ id: 'cat_query', name: '设备查询', commands: [] });
    saveKey(store, 'cmdGroups');
  }
  const activeId = getActiveCmdGroupId();
  const defaultGid = group?.id || (activeId !== 'all' ? activeId : store.cmdGroups[0].id);
  openSheet(
    `<span>${existing ? '编辑快捷命令' : '新增快捷命令'}</span>`,
    `
      <div class="formRow"><label>所属分类</label>
        <select id="ncCat">
          ${store.cmdGroups.map((g) => `<option value="${esc(g.id)}" ${g.id === defaultGid ? 'selected' : ''}>${esc(g.name)}</option>`).join('')}
        </select>
      </div>
      <div class="formRow"><label>名称</label><input id="ncName" value="${esc(existing?.name || '')}" placeholder="如：查看报错日志" /></div>
      <div class="formRow"><label>命令内容（可用 {{变量}} 占位）</label><input id="ncText" value="${esc(existing?.text || '')}" placeholder="grep -n ERROR {{日志路径}}" /></div>
      <label class="checkRow">
        <input type="checkbox" id="ncConfirm" ${existing?.confirm ? 'checked' : ''} />
        <span>发送前需要二次确认（快捷栏标红警示）</span>
      </label>
      <div class="sheetActions">
        ${existing ? `<button type="button" class="btnDanger" id="ncDel">删除</button>` : `<button type="button" class="btnSecondary" id="ncNo">返回</button>`}
        <button type="button" class="btnPrimary" id="ncOk">保存</button>
      </div>
    `,
  );
  if ($('#ncNo')) $('#ncNo').onclick = () => openQuickCommandSheet(session);
  if ($('#ncDel')) {
    $('#ncDel').onclick = () => {
      if (group && Array.isArray(group.commands)) {
        group.commands = group.commands.filter((c) => c.id !== existing.id);
      }
      saveKey(store, 'cmdGroups');
      render();
      openQuickCommandSheet(session);
      toast('已删除快捷命令');
    };
  }
  $('#ncOk').onclick = () => {
    const targetGid = $('#ncCat')?.value || defaultGid;
    const name = $('#ncName').value.trim();
    const text = $('#ncText').value.trim();
    const confirm = Boolean($('#ncConfirm')?.checked);
    if (!name || !text) return toast('请填写名称和命令');
    const targetGroup = store.cmdGroups.find((g) => g.id === targetGid) || store.cmdGroups[0];
    if (!Array.isArray(targetGroup.commands)) targetGroup.commands = [];
    if (existing) {
      if (group && group.id !== targetGroup.id && Array.isArray(group.commands)) {
        group.commands = group.commands.filter((c) => c.id !== existing.id);
        targetGroup.commands.push(existing);
      }
      existing.name = name;
      existing.text = text;
      existing.confirm = confirm;
    } else {
      targetGroup.commands.push({ id: uid(), name, text, confirm });
    }
    store.prefs.activeCmdCat = targetGroup.id;
    saveKey(store, 'prefs');
    saveKey(store, 'cmdGroups');
    render();
    openQuickCommandSheet(session);
    toast(confirm ? '已保存（开启二次确认）' : '已保存快捷命令');
  };
}

function openQuickCommandSheet(session) {
  const groups = store.cmdGroups;
  const activeId = getActiveCmdGroupId();
  const activeGroup = activeId === 'all' ? null : groups.find((g) => g.id === activeId) || null;
  const guardOn = isDangerCmdGuardEnabled();
  const rows = activeGroup
    ? (activeGroup.commands || []).map((cmd) => ({ group: activeGroup, cmd }))
    : groups.flatMap((g) => (g.commands || []).map((cmd) => ({ group: g, cmd })));
  const cmdMap = new Map(rows.map((r) => [r.cmd.id, r]));

  openSheet(
    `<span>快捷命令与分类</span>`,
    `
      <div class="catChipBar">
        ${groups
          .map(
            (g) => `<button type="button" class="catChip ${activeId === g.id ? 'active' : ''}" data-sc="${esc(g.id)}">${esc(g.name)} (${(g.commands || []).length})</button>`,
          )
          .join('')}
        <button type="button" class="catChip ${activeId === 'all' ? 'active' : ''}" data-sc="all">全部</button>
        <button type="button" class="catChip add" id="qcAddCat">+ 新建分类</button>
      </div>
      ${
        activeGroup
          ? `<div class="catMetaBar">
              <span>当前分类：<b>${esc(activeGroup.name)}</b>（${(activeGroup.commands || []).length} 条）</span>
              <div class="catMetaOps">
                <button type="button" class="miniLink" id="qcRenCat">重命名</button>
                ${groups.length > 1 ? `<button type="button" class="miniLink bad" id="qcDelCat">删除分类</button>` : ''}
              </div>
            </div>`
          : `<div class="catMetaBar"><span>全部分类汇总（共 ${rows.length} 条命令）</span></div>`
      }
      <div class="cmdList">
        ${
          rows.length
            ? rows
                .map(
                  ({ group, cmd }) => `<div class="cmdRow ${cmd.confirm ? 'isWarn' : ''}">
                    <button type="button" class="cmdMain" data-cmd-id="${esc(cmd.id)}">
                      <span class="cmdTop">
                        <strong>${esc(cmd.name)}</strong>
                        ${activeId === 'all' ? `<span class="tagChip">${esc(group.name)}</span>` : ''}
                        ${cmd.confirm ? '<span class="tagChip bad">⚠ 需确认</span>' : ''}
                      </span>
                      <code>${esc(cmd.text)}</code>
                    </button>
                    <button type="button" class="cmdEditBtn" data-cmd-edit="${esc(cmd.id)}">编辑</button>
                  </div>`,
                )
                .join('')
            : `<div style="padding:14px;text-align:center;" class="muted">当前分类暂无命令，点下方「+ 新增命令」添加</div>`
        }
      </div>
      <button type="button" class="guardRow" id="qcGuard">
        <span class="guardRowText">
          <b>手动输入高危命令也二次确认</b>
          <small>自动拦截 reboot / poweroff / shutdown / rm -rf 等</small>
        </span>
        <span class="tagChip ${guardOn ? 'ok' : ''}">${guardOn ? '已开启' : '已关闭'}</span>
      </button>
      <div class="sheetActions">
        <button type="button" class="btnSecondary" id="qcImport">导入桌面命令 JSON</button>
        <button type="button" class="btnPrimary" id="qcAdd">+ 新增命令</button>
      </div>
    `,
  );

  overlayEl.querySelectorAll('[data-sc]').forEach((btn) => {
    btn.onclick = () => {
      store.prefs.activeCmdCat = btn.getAttribute('data-sc');
      saveKey(store, 'prefs');
      render();
      openQuickCommandSheet(session);
    };
  });
  $('#qcAddCat').onclick = () => openCategoryEditor(session, null);
  if ($('#qcRenCat')) $('#qcRenCat').onclick = () => openCategoryEditor(session, activeGroup);
  if ($('#qcDelCat')) {
    $('#qcDelCat').onclick = () => {
      const removedName = activeGroup.name;
      store.cmdGroups = store.cmdGroups.filter((g) => g.id !== activeGroup.id);
      store.prefs.activeCmdCat = store.cmdGroups[0]?.id || 'all';
      saveKey(store, 'cmdGroups');
      saveKey(store, 'prefs');
      render();
      openQuickCommandSheet(session);
      toast(`已删除分类「${removedName}」`);
    };
  }
  $('#qcGuard').onclick = () => {
    store.prefs.dangerCmdGuard = !isDangerCmdGuardEnabled();
    saveKey(store, 'prefs');
    toast(store.prefs.dangerCmdGuard ? '已开启手动高危命令拦截' : '已关闭手动高危命令拦截');
    openQuickCommandSheet(session);
  };
  $('#qcImport').onclick = async () => {
    closeSheet();
    await handleImportCommandGroups();
  };
  $('#qcAdd').onclick = () => openQuickCommandEditor(session, activeGroup || store.cmdGroups[0] || null, null);
  overlayEl.querySelectorAll('[data-cmd-id]').forEach((btn) => {
    btn.onclick = () => {
      const entry = cmdMap.get(btn.getAttribute('data-cmd-id'));
      closeSheet();
      if (entry) triggerTemplateCommand(session, entry.cmd);
    };
  });
  overlayEl.querySelectorAll('[data-cmd-edit]').forEach((btn) => {
    btn.onclick = () => {
      const entry = cmdMap.get(btn.getAttribute('data-cmd-edit'));
      if (entry) openQuickCommandEditor(session, entry.group, entry.cmd);
    };
  });
}

// === Renderers ===
function renderHeader() {
  const activeDoc = state.openDocs.find((d) => d.id === state.activeDocId);
  const inTerm = !activeDoc && state.tab === 'terminal';
  if (activeDoc || inTerm) {
    headerEl.innerHTML = '';
    return;
  }
  const titles = { connect: 'Log Viewer', files: '文件浏览', settings: '设置' };
  headerEl.innerHTML = `
    <div class="appBar">
      <div class="appTitleWrap">
        <span class="brandDot">LV</span>
        <span class="appTitle">${titles[state.tab]}</span>
        <button type="button" class="connPill ${state.sshConnected ? '' : 'off'}" id="hdrConn">
          <span class="dotLive"></span>
          <span>${state.sshConnected ? esc(state.sshConnected.name) : '未连接 SSH'}</span>
          ${state.sshConnected ? '<span style="opacity:.75;margin-left:2px;">✕</span>' : ''}
        </button>
      </div>
      <div class="barActions">
        <button type="button" class="iconBtn" id="hdrUpd" aria-label="检查更新">${icon('download', 19)}<span class="updateDot"></span></button>
        <button type="button" class="iconBtn" id="hdrTheme" aria-label="切换主题">${icon(store.prefs.dark ? 'sun' : 'moon', 19)}</button>
      </div>
    </div>
  `;
  $('#hdrUpd').onclick = () => updater.checkManual();
  $('#hdrTheme').onclick = () => {
    store.prefs.dark = !store.prefs.dark;
    saveKey(store, 'prefs');
    applyTheme();
    render();
  };
  $('#hdrConn').onclick = () => {
    if (state.sshConnected) {
      openDisconnectSshSheet();
    } else if (state.lastSshConfig) {
      void performSshConnect(state.lastSshConfig.profile, state.lastSshConfig.cfg, {
        jumpToFiles: state.tab === 'files',
      });
    } else {
      state.tab = 'connect';
      state.proto = 'ssh';
      render();
    }
  };
}

function renderNav() {
  const activeDoc = state.openDocs.find((d) => d.id === state.activeDocId);
  const inTerm = !activeDoc && state.tab === 'terminal';
  const hide = Boolean(activeDoc) || (inTerm && state.termImmersive);
  navEl.hidden = hide;
  navEl.classList.toggle('darkTerm', inTerm);
  if (hide) return;

  const items = [
    { id: 'connect', ico: 'connect', label: '连接', badge: 0 },
    { id: 'files', ico: 'files', label: '文件', badge: state.openDocs.length },
    { id: 'terminal', ico: 'terminal', label: '终端', badge: state.termSessions.length },
    { id: 'settings', ico: 'settings', label: '设置', badge: 0 },
  ];
  navEl.innerHTML = items
    .map(
      (t) => `
    <button type="button" class="navBtn ${state.tab === t.id ? 'active' : ''}" data-nav="${t.id}">
      <span class="navIconWrap">${icon(t.ico, state.landscape ? 14 : 16)}${
        !state.landscape && t.badge ? `<span class="navCount">${t.badge}</span>` : ''
      }</span>
      <span>${t.label}</span>
      ${state.landscape && t.badge ? `<span class="navCount">${t.badge}</span>` : ''}
    </button>
  `,
    )
    .join('');
  navEl.querySelectorAll('[data-nav]').forEach((b) => {
    b.onclick = () => {
      state.tab = b.getAttribute('data-nav');
      if (state.tab === 'files' && state.fileTab === 'local') void refreshCachedFiles();
      applyTheme();
      applyOrientation();
      render();
    };
  });
}

function renderConnect() {
  const list =
    state.proto === 'ssh'
      ? store.sshProfiles
      : state.proto === 'telnet'
        ? store.telnetNodes
        : allWebNodes();

  pageEl.innerHTML = `
    <div class="scrollPage">
      <div class="seg">
        <button type="button" class="${state.proto === 'ssh' ? 'active' : ''}" data-p="ssh">SSH / SFTP</button>
        <button type="button" class="${state.proto === 'telnet' ? 'active' : ''}" data-p="telnet">直连 Telnet</button>
        <button type="button" class="${state.proto === 'web' ? 'active' : ''}" data-p="web">Web Telnet</button>
      </div>

      <div class="sectionHead">
        <span>已保存节点 (${list.length})</span>
        <div style="display:flex;gap:6px;">
          ${state.proto === 'ssh' ? `<button type="button" class="miniLink" id="btnManageJumps">跳板机 (${store.jumpProfiles.length})</button>` : ''}
          <button type="button" class="miniLink" id="btnAddNode">+ 新增节点</button>
        </div>
      </div>

      ${
        list.length
          ? list
              .map((n, idx) => {
                const isConn = state.proto === 'ssh' && state.sshConnected?.name === n.name;
                const icoCls = state.proto === 'ssh' ? '' : state.proto === 'telnet' ? 'telnet' : 'web';
                const icoTxt = state.proto === 'ssh' ? 'SSH' : state.proto === 'telnet' ? 'TEL' : 'WEB';
                const sub =
                  state.proto === 'ssh'
                    ? `${n.username}@${n.host}:${n.port}${n.jumpName ? ' · 经 ' + n.jumpName : ''}`
                    : state.proto === 'telnet'
                      ? `${n.host}:${n.port}${n.keepaliveInterval ? ` · 保活 ${n.keepaliveInterval}s` : ''}`
                      : `${n.address}${n.username ? ' · ' + n.username : ''}`;
                const hasPwd =
                  state.proto === 'ssh'
                    ? hasSecret(sshSecretKey(n.name))
                    : state.proto === 'web'
                      ? Boolean(n.username && hasSecret(webSecretKey(n.address, n.username)))
                      : false;
                return `
                  <div class="nodeCard ${isConn ? 'connected' : ''}">
                    <div class="nodeIco ${icoCls}">${icoTxt}</div>
                    <div class="nodeInfo">
                      <div class="nodeName">
                        <span>${esc(n.name)}</span>
                        ${isConn ? '<span class="tagChip ok">在线</span>' : ''}
                        ${n.jumpName ? '<span class="tagChip">跳板</span>' : ''}
                        ${n.preset ? '<span class="tagChip ok">内置</span>' : ''}
                        ${hasPwd ? '<span class="tagChip">已存密码</span>' : ''}
                      </div>
                      <div class="nodeSub">${esc(sub)}</div>
                    </div>
                    <div class="nodeOps">
                      ${n.preset ? '' : `<button type="button" class="pillBtn ghost" data-edit="${idx}">编辑</button>`}
                      ${
                        isConn
                          ? `<button type="button" class="pillBtn danger" data-disc="1">断开</button>
                             <button type="button" class="pillBtn soft" data-open-term="1">终端</button>`
                          : `<button type="button" class="pillBtn" data-go="${idx}">连接</button>`
                      }
                    </div>
                  </div>
                `;
              })
              .join('')
          : `<div class="emptyCard">
              <div>暂无已保存的 ${state.proto === 'ssh' ? 'SSH' : state.proto === 'telnet' ? 'Telnet' : 'Web Telnet'} 节点</div>
              <div style="display:flex;gap:8px;margin-top:4px;">
                <button type="button" class="pillBtn" id="emptyAdd">+ 新增节点</button>
                <button type="button" class="pillBtn soft" id="emptyImp">导入桌面配置</button>
              </div>
            </div>`
      }

      <div class="actionRow">
        <button type="button" class="actionTile" id="btnImpCfg">导入桌面配置 JSON</button>
        <button type="button" class="actionTile" id="btnOpenLocal">打开手机本地文件</button>
      </div>
    </div>
  `;

  pageEl.querySelectorAll('[data-p]').forEach((b) => {
    b.onclick = () => {
      state.proto = b.getAttribute('data-p');
      render();
    };
  });
  $('#btnAddNode').onclick = () => openNodeEditor(state.proto);
  if ($('#emptyAdd')) $('#emptyAdd').onclick = () => openNodeEditor(state.proto);
  if ($('#emptyImp')) $('#emptyImp').onclick = handleImportDesktopConfig;
  $('#btnImpCfg').onclick = handleImportDesktopConfig;
  $('#btnOpenLocal').onclick = handleImportLocalFile;

  const jmpBtn = $('#btnManageJumps');
  if (jmpBtn) {
    jmpBtn.onclick = () => {
      openSheet(
        `<span>跳板机管理 (${store.jumpProfiles.length})</span>`,
        `
          <div class="fileList">
            ${
              store.jumpProfiles.length
                ? store.jumpProfiles
                    .map(
                      (j, i) => `<div class="fileRow" data-ej="${i}">
                      <span class="fileBadge fb-dir">JMP</span>
                      <div class="fileMeta"><div class="fileName">${esc(j.name)}</div><div class="fileSub">${esc(j.username)}@${esc(j.host)}:${j.port}</div></div>
                      <span class="muted">编辑 ›</span>
                    </div>`,
                    )
                    .join('')
                : `<div style="padding:16px;text-align:center;" class="muted">暂无跳板机</div>`
            }
          </div>
          <button type="button" class="btnPrimary" id="addJumpBtn">+ 新增跳板机</button>
        `,
      );
      $('#addJumpBtn').onclick = () => openNodeEditor('jump');
      overlayEl.querySelectorAll('[data-ej]').forEach((r) => {
        r.onclick = () => openNodeEditor('jump', store.jumpProfiles[Number(r.getAttribute('data-ej'))]);
      });
    };
  }

  pageEl.querySelectorAll('[data-edit]').forEach((b) => {
    b.onclick = () => openNodeEditor(state.proto, list[Number(b.getAttribute('data-edit'))]);
  });
  pageEl.querySelectorAll('[data-disc]').forEach((b) => {
    b.onclick = openDisconnectSshSheet;
  });
  pageEl.querySelectorAll('[data-open-term]').forEach((b) => {
    b.onclick = openSshTerminal;
  });
  pageEl.querySelectorAll('[data-go]').forEach((b) => {
    b.onclick = () => {
      const node = list[Number(b.getAttribute('data-go'))];
      if (state.proto === 'ssh') void connectSshProfile(node);
      else if (state.proto === 'telnet') void connectTelnetNode(node);
      else openWebTelnetLoginSheet(node);
    };
  });
}

function classifyBadge(name, isDir) {
  if (isDir) return ['DIR', 'fb-dir'];
  const l = name.toLowerCase();
  if (l.endsWith('.pcap') || l.endsWith('.pcapng') || l.endsWith('.cap')) return ['CAP', 'fb-pcap'];
  if (l.endsWith('.sqlite') || l.endsWith('.sqlite3') || l.endsWith('.db') || l.endsWith('.db3'))
    return ['SQL', 'fb-db'];
  if (l.endsWith('.zip') || l.endsWith('.tar.gz') || l.endsWith('.tgz') || l.endsWith('.tar') || l.endsWith('.gz'))
    return ['ARC', 'fb-gz'];
  return ['LOG', 'fb-log'];
}

function openBatchSearchSheet() {
  openSheet(
    `<span>远程目录跨文件搜索</span>`,
    `
      <p class="sheetMsg">目录：<code>${esc(state.remotePath)}</code>（单文件上限 12 MB）</p>
      <div class="formRow"><label>文件名通配符</label><input id="bsPat" value="*.log" /></div>
      <div class="formRow"><label>搜索关键词</label><input id="bsQuery" placeholder="如：ERROR / timeout" /></div>
      <div class="sheetActions">
        <button type="button" class="btnSecondary" id="bsNo">取消</button>
        <button type="button" class="btnPrimary" id="bsGo">开始搜索</button>
      </div>
      <div id="bsRes"></div>
    `,
  );
  $('#bsNo').onclick = closeSheet;
  $('#bsGo').onclick = async () => {
    const query = $('#bsQuery').value.trim();
    if (!query) return toast('请输入关键词');
    $('#bsRes').innerHTML = '<p class="sheetMsg">正在搜索…</p>';
    try {
      const res = await invoke('sftp_search_files', {
        directory: state.remotePath,
        pattern: $('#bsPat').value.trim() || '*',
        query,
        regex: false,
        caseSensitive: false,
      });
      const matches = res.matches || [];
      $('#bsRes').innerHTML = matches.length
        ? `<div class="fileList" style="max-height:220px;overflow-y:auto;">${matches
            .map(
              (m) => `<div class="fileRow" data-open-match="${esc(m.file)}">
                <div class="fileMeta">
                  <div class="fileName">${esc(m.name)} : 第 ${m.line} 行</div>
                  <div class="fileSub">${esc(m.text)}</div>
                </div>
              </div>`,
            )
            .join('')}</div>`
        : `<p class="sheetMsg">已搜索 ${res.searchedFiles} 个文件，未找到匹配行。</p>`;
      overlayEl.querySelectorAll('[data-open-match]').forEach((row) => {
        row.onclick = async () => {
          const remotePath = row.getAttribute('data-open-match');
          closeSheet();
          try {
            const summary = await invoke('doc_open_remote', { remotePath });
            await attachDocSummary(summary);
          } catch (err) {
            toast(err.message);
          }
        };
      });
    } catch (err) {
      $('#bsRes').innerHTML = `<p class="sheetMsg">${esc(err.message)}</p>`;
    }
  };
}

function renderFiles() {
  const filterRe = state.fileFilter.trim()
    ? new RegExp(
        state.fileFilter
          .trim()
          .replace(/[.+^${}()|[\]\\]/g, '\\$&')
          .replace(/\*/g, '.*')
          .replace(/\?/g, '.'),
        'i',
      )
    : null;

  const list =
    state.fileTab === 'remote'
      ? state.remoteEntries.filter((e) => !filterRe || filterRe.test(e.name))
      : state.cachedFiles.filter((e) => !filterRe || filterRe.test(e.name));

  const isFav = store.favPaths.includes(state.remotePath);

  pageEl.innerHTML = `
    <div class="scrollPage">
      ${
        state.openDocs.length
          ? `
        <div class="openDock">
          <span class="openDockLabel">已打开 (${state.openDocs.length})</span>
          ${state.openDocs
            .map(
              (d) => `<span class="docPill" data-reopen-doc="${esc(d.id)}">
                <span>${esc(d.name)}</span>
                <button type="button" class="tabX" data-x-doc="${esc(d.id)}" aria-label="关闭">×</button>
              </span>`,
            )
            .join('')}
        </div>
      `
          : ''
      }

      <div class="seg">
        <button type="button" class="${state.fileTab === 'remote' ? 'active' : ''}" data-ft="remote">远程 SFTP</button>
        <button type="button" class="${state.fileTab === 'local' ? 'active' : ''}" data-ft="local">本机与缓存 (${state.cachedFiles.length})</button>
      </div>

      ${
        state.fileTab === 'remote'
          ? state.sshConnected
            ? `
            <div class="pathBar">
              <button type="button" class="pillBtn ghost" id="btnUpDir" style="padding:4px 8px;">↑</button>
              <input class="pathInput" id="pathInp" value="${esc(state.remotePath)}" />
              <button type="button" class="iconBtn" id="btnFavPath" title="收藏路径">${icon(isFav ? 'starFill' : 'star', 16)}</button>
              <button type="button" class="pillBtn soft" id="btnRefreshDir" style="padding:4px 8px;">刷新</button>
            </div>
            <div class="favStrip">
              ${store.favPaths.map((p) => `<button type="button" class="favChip ${state.remotePath === p ? 'active' : ''}" data-fav="${esc(p)}">${esc(p)}</button>`).join('')}
              <button type="button" class="favChip" id="btnBatchSearch">跨文件搜索</button>
              <button type="button" class="favChip" id="btnOpenSshShell">打开 SSH 终端</button>
            </div>
          `
            : `<div class="emptyCard">
                <div>尚未连接 SSH 服务器</div>
                <button type="button" class="pillBtn" id="goConnBtn">前往连接页</button>
              </div>`
          : `
            <div class="actionRow">
              <button type="button" class="pillBtn" id="btnPickLocal">+ 导入手机文件</button>
              <button type="button" class="pillBtn ghost" id="btnRefreshLocal">刷新缓存列表</button>
            </div>
          `
      }

      ${
        state.fileTab === 'local' || state.sshConnected
          ? `
        <div class="searchBar">
          <input id="fileFilterInp" placeholder="过滤文件名（支持 * 通配符）…" value="${esc(state.fileFilter)}" />
        </div>
        <div class="fileList">
          ${
            list.length
              ? list
                  .map((f, idx) => {
                    const [badge, cls] = classifyBadge(f.name, Boolean(f.directory));
                    const isArchive = /\.(zip|tgz|tar|tar\.gz)$/i.test(f.name);
                    return `
                      <div class="fileRow" data-fidx="${idx}">
                        <span class="fileBadge ${cls}">${badge}</span>
                        <div class="fileMeta">
                          <div class="fileName">${esc(f.name)}</div>
                          <div class="fileSub">${f.directory ? '目录' : fmtSize(f.size)}</div>
                        </div>
                        <span class="muted" style="font-size:12px;">${isArchive ? '解压' : '›'}</span>
                      </div>
                    `;
                  })
                  .join('')
              : `<div style="padding:20px;text-align:center;" class="muted">当前列表为空</div>`
          }
        </div>
      `
          : ''
      }
    </div>
  `;

  pageEl.querySelectorAll('[data-reopen-doc]').forEach((el) => {
    el.onclick = (e) => {
      if (e.target.closest('[data-x-doc]')) return;
      state.activeDocId = el.getAttribute('data-reopen-doc');
      applyOrientation();
      render();
    };
  });
  pageEl.querySelectorAll('[data-x-doc]').forEach((b) => {
    b.onclick = (e) => {
      e.stopPropagation();
      void closeDoc(b.getAttribute('data-x-doc'));
    };
  });
  pageEl.querySelectorAll('[data-ft]').forEach((b) => {
    b.onclick = () => {
      state.fileTab = b.getAttribute('data-ft');
      if (state.fileTab === 'local') void refreshCachedFiles();
      render();
    };
  });

  if ($('#goConnBtn')) $('#goConnBtn').onclick = () => { state.tab = 'connect'; render(); };
  if ($('#btnUpDir')) $('#btnUpDir').onclick = () => void refreshRemoteDir(parentPosix(state.remotePath));
  if ($('#btnRefreshDir')) $('#btnRefreshDir').onclick = () => void refreshRemoteDir($('#pathInp').value.trim() || '/');
  if ($('#pathInp')) {
    $('#pathInp').onkeydown = (e) => {
      if (e.key === 'Enter') void refreshRemoteDir(e.target.value.trim() || '/');
    };
  }
  if ($('#btnFavPath')) {
    $('#btnFavPath').onclick = () => {
      if (isFav) store.favPaths = store.favPaths.filter((p) => p !== state.remotePath);
      else store.favPaths.unshift(state.remotePath);
      saveKey(store, 'favPaths');
      render();
    };
  }
  if ($('#btnBatchSearch')) $('#btnBatchSearch').onclick = openBatchSearchSheet;
  if ($('#btnOpenSshShell')) $('#btnOpenSshShell').onclick = openSshTerminal;
  if ($('#btnPickLocal')) $('#btnPickLocal').onclick = handleImportLocalFile;
  if ($('#btnRefreshLocal')) $('#btnRefreshLocal').onclick = refreshCachedFiles;
  pageEl.querySelectorAll('[data-fav]').forEach((b) => {
    b.onclick = () => void refreshRemoteDir(b.getAttribute('data-fav'));
  });
  if ($('#fileFilterInp')) {
    $('#fileFilterInp').oninput = (e) => {
      state.fileFilter = e.target.value;
      render();
      const el = $('#fileFilterInp');
      if (el) {
        el.focus();
        el.setSelectionRange(el.value.length, el.value.length);
      }
    };
  }

  pageEl.querySelectorAll('[data-fidx]').forEach((row) => {
    row.onclick = async () => {
      const f = list[Number(row.getAttribute('data-fidx'))];
      if (!f) return;
      if (state.fileTab === 'remote') {
        const full = joinPosix(state.remotePath, f.name);
        if (f.directory) return refreshRemoteDir(full);
        if (/\.(zip|tgz|tar|tar\.gz)$/i.test(f.name)) {
          toast(`正在下载并解压 ${f.name}…`);
          try {
            const res = await invoke('doc_extract_remote', { remotePath: full });
            await refreshCachedFiles();
            toast(`已解压 ${res.paths?.length || 0} 个文件到本机缓存`);
            state.fileTab = 'local';
            render();
          } catch (err) {
            toast(err.message);
          }
          return;
        }
        toast(`正在打开 ${f.name}…`);
        try {
          const summary = await invoke('doc_open_remote', { remotePath: full });
          await attachDocSummary(summary);
        } catch (err) {
          toast(err.message);
        }
      } else {
        toast(`正在打开 ${f.name}…`);
        try {
          const summary = await invoke('doc_open_cached', { path: f.path });
          await attachDocSummary(summary);
        } catch (err) {
          toast(err.message);
        }
      }
    };
  });
}

function openTermMoreSheet(active) {
  if (!active) return;
  const termFont = Number(store.prefs.termFontSize || 10.5);
  const termWrap = Boolean(store.prefs.termWrap);
  const echoOn = isLocalEchoEnabled(active.protocol);
  openSheet(
    `<span>终端设置与操作 · ${esc(active.title)}</span>`,
    `
      ${
        active.online
          ? `<button type="button" class="menuItem danger" id="tmDisc"><span>断开当前连接（保留标签）</span><span>断开</span></button>`
          : `<button type="button" class="menuItem primary" id="tmReconn"><span>↻ 重新连接当前会话</span><span>重连</span></button>`
      }
      ${
        active.protocol === 'web'
          ? `<button type="button" class="menuItem" id="tmWeb40"><span>每 40 秒发送 net-link 7</span><span class="tagChip ${active.periodic40 ? 'ok' : ''}">${active.periodic40 ? '已开启' : '已关闭'}</span></button>`
          : ''
      }
      <button type="button" class="menuItem" id="tmEcho"><span>本地回显（发送时显示命令）</span><span class="tagChip ${echoOn ? 'ok' : ''}">${echoOn ? '已开启' : '已关闭'}</span></button>
      <button type="button" class="menuItem" id="tmWrap"><span>终端自动折行</span><span class="tagChip ${termWrap ? 'ok' : ''}">${termWrap ? '已折行' : '不折行'}</span></button>
      <button type="button" class="menuItem" id="tmClear"><span>清空当前终端屏幕</span><span class="muted">清屏</span></button>
      <button type="button" class="menuItem" id="tmSave"><span>保存会话输出为本地日志</span><span class="muted">保存</span></button>
      <button type="button" class="menuItem" id="tmImm"><span>沉浸全屏（隐藏底部导航）</span><span class="tagChip ${state.termImmersive ? 'ok' : ''}">${state.termImmersive ? '已开启' : '已关闭'}</span></button>
      <div class="menuGrid3">
        <button type="button" class="pillBtn ghost" id="tmZmOut">字体 A-</button>
        <button type="button" class="pillBtn ghost" id="tmZmReset">${termFont.toFixed(1)}px</button>
        <button type="button" class="pillBtn ghost" id="tmZmIn">字体 A+</button>
      </div>
    `,
  );

  const adjustFont = (val) => {
    const next = Math.max(7, Math.min(22, Math.round(val * 2) / 2));
    store.prefs.termFontSize = next;
    saveKey(store, 'prefs');
    const sc = $('#termScreen');
    if (sc) sc.style.fontSize = `${next}px`;
    const btn = $('#tmZmReset');
    if (btn) btn.textContent = `${next.toFixed(1)}px`;
    showZoomHud(next);
  };
  $('#tmZmOut').onclick = () => adjustFont(Number(store.prefs.termFontSize || 10.5) - 1);
  $('#tmZmIn').onclick = () => adjustFont(Number(store.prefs.termFontSize || 10.5) + 1);
  $('#tmZmReset').onclick = () => adjustFont(10.5);

  if ($('#tmDisc')) {
    $('#tmDisc').onclick = () => {
      closeSheet();
      invoke('term_close', { id: active.id }).catch(() => {});
      active.online = false;
      active.text += '\r\n[连接已手动断开]\r\n';
      toast('已断开，可随时点击重连');
      render();
    };
  }
  if ($('#tmReconn')) {
    $('#tmReconn').onclick = () => {
      closeSheet();
      void reconnectTerminal(active);
    };
  }
  if ($('#tmWeb40')) {
    $('#tmWeb40').onclick = async () => {
      if (!active.online) return toast('会话已断开，请先重连');
      if (!active.connectionId) return toast('等待 Web Telnet 就绪…');
      try {
        const next = !active.periodic40;
        await invoke('term_set_web_periodic', {
          id: active.id,
          enabled: next,
          connectionId: active.connectionId,
        });
        active.periodic40 = next;
        toast(next ? '已开启每 40 秒发送 net-link 7' : '已关闭定时发送');
        render();
        openTermMoreSheet(active);
      } catch (err) {
        toast(err.message);
      }
    };
  }
  $('#tmEcho').onclick = () => {
    const next = !isLocalEchoEnabled(active.protocol);
    setLocalEchoEnabled(active.protocol, next);
    toast(next ? '已开启本地回显' : '已关闭本地回显');
    openTermMoreSheet(active);
  };
  $('#tmWrap').onclick = () => {
    store.prefs.termWrap = !store.prefs.termWrap;
    saveKey(store, 'prefs');
    render();
    openTermMoreSheet(active);
  };
  $('#tmClear').onclick = () => {
    active.text = '';
    closeSheet();
    render();
    toast('已清屏');
  };
  $('#tmSave').onclick = async () => {
    closeSheet();
    try {
      const res = await invoke('term_save_output', { id: active.id });
      toast(`已保存会话日志：${res.name}`);
    } catch (err) {
      toast(err.message);
    }
  };
  $('#tmImm').onclick = () => {
    state.termImmersive = !state.termImmersive;
    applyOrientation();
    closeSheet();
    render();
  };
}

function renderTerminal() {
  const active =
    state.termSessions.find((s) => s.id === state.activeTermId) || state.termSessions[0] || null;
  if (active) state.activeTermId = active.id;

  const activeCatId = getActiveCmdGroupId();
  const visibleCmds = getVisibleQuickCommands();
  const termFont = Number(store.prefs.termFontSize || 10.5);
  const termWrap = Boolean(store.prefs.termWrap);

  pageEl.innerHTML = `
    <div class="termWrap">
      <div class="termHeader">
        <div class="termTabs">
          ${state.termSessions
            .map(
              (s) => `
            <span class="termTab ${s.id === active?.id ? 'active' : ''}" data-ts="${esc(s.id)}">
              <span class="dotLive" style="color:${s.online ? '#4ade80' : '#f59e0b'}"></span>
              <span>${esc(s.title)}</span>
              <button type="button" class="tabX" data-close-term="${esc(s.id)}" aria-label="关闭会话">×</button>
            </span>
          `,
            )
            .join('')}
        </div>
        ${
          active
            ? `<button type="button" class="termMoreBtn" id="btnTermMore" aria-label="终端更多操作">⋯${active.periodic40 || state.termImmersive ? '<span class="moreDot"></span>' : ''}</button>`
            : ''
        }
      </div>

      ${
        active
          ? `
        <div class="termScreen ${termWrap ? 'wrap' : ''}" id="termScreen" style="font-size:${termFont}px">${ansiToHtml(active.text)}</div>
        <div class="zoomHud" id="zoomHud">${termFont.toFixed(1)}px</div>
        ${
          !active.online
            ? `<div class="reconnBanner">
                <span>${active.reconnecting ? '正在重新连接…' : '会话已断开'}</span>
                <button type="button" class="keyBtn primary" id="btnBarReconn" ${active.reconnecting ? 'disabled' : ''}>↻ 立即重连</button>
              </div>`
            : ''
        }
        <div class="catStrip" id="catStrip">
          ${store.cmdGroups
            .map(
              (g) =>
                `<button type="button" class="catTab ${activeCatId === g.id ? 'active' : ''}" data-cat-tab="${esc(g.id)}">${esc(g.name)} (${(g.commands || []).length})</button>`,
            )
            .join('')}
          <button type="button" class="catTab ${activeCatId === 'all' ? 'active' : ''}" data-cat-tab="all">全部</button>
        </div>
        <div class="termKeys noTopBorder">
          <button type="button" class="keyBtn accent" id="btnQuickCmd">⚡ 管理</button>
          ${visibleCmds
            .map(
              (c) =>
                `<button type="button" class="keyBtn ${c.confirm ? 'cmdWarn' : 'cmd'}" data-qcmd-id="${esc(c.id)}">${
                  c.confirm ? '<span class="warnMark">⚠</span>' : ''
                }${esc(c.name)}</button>`,
            )
            .join('')}
          ${active.protocol === 'ssh' ? `<button type="button" class="keyBtn danger" data-seq="\x03">Ctrl+C</button>` : ''}
        </div>
        <form class="termInputRow" id="termForm">
          <button type="button" class="keyBtn" id="btnHistUp" title="上一条已发命令">↑</button>
          <button type="button" class="keyBtn" id="btnHistDn" title="下一条已发命令">↓</button>
          <input class="termInput" id="termInp" placeholder="${active.online ? '输入命令并发送…' : '已断开，点击重连或直接回车重连…'}" autocomplete="off" autocorrect="off" autocapitalize="off" spellcheck="false" />
          <button type="submit" class="termSend" ${active.reconnecting ? 'disabled' : ''}>${active.online ? '发送' : '重连'}</button>
        </form>
      `
          : `
        <div class="termEmpty">
          <div style="font-size:26px;font-family:var(--mono);">&gt;_</div>
          <div style="font-size:14px;font-weight:600;color:#e2e8f0;">暂无活跃终端会话</div>
          <div style="font-size:12px;">请从「连接」页打开 SSH、直连 Telnet 或 Web Telnet 终端。</div>
          <div style="display:flex;gap:8px;margin-top:4px;">
            ${state.sshConnected ? `<button type="button" class="pillBtn" id="btnNewSshTerm">新建 SSH 终端</button>` : ''}
            <button type="button" class="pillBtn soft" id="btnGoConnFromTerm">前往连接页</button>
          </div>
        </div>
      `
      }
    </div>
  `;

  const sc = $('#termScreen');
  if (sc) {
    sc.scrollTop = sc.scrollHeight;
    attachPinchZoom(
      sc,
      () => Number(store.prefs.termFontSize || 10.5),
      (next) => {
        store.prefs.termFontSize = next;
        sc.style.fontSize = `${next}px`;
      },
      () => saveKey(store, 'prefs'),
    );
  }

  pageEl.querySelectorAll('[data-ts]').forEach((el) => {
    el.onclick = (e) => {
      if (e.target.closest('[data-close-term]')) return;
      state.activeTermId = el.getAttribute('data-ts');
      render();
    };
  });
  pageEl.querySelectorAll('[data-close-term]').forEach((b) => {
    b.onclick = (e) => {
      e.stopPropagation();
      closeTermSession(b.getAttribute('data-close-term'));
    };
  });
  if ($('#btnNewSshTerm')) $('#btnNewSshTerm').onclick = openSshTerminal;
  if ($('#btnGoConnFromTerm')) $('#btnGoConnFromTerm').onclick = () => { state.tab = 'connect'; render(); };

  if (active) {
    $('#btnTermMore').onclick = () => openTermMoreSheet(active);
    if ($('#btnBarReconn')) $('#btnBarReconn').onclick = () => void reconnectTerminal(active);
    $('#btnQuickCmd').onclick = () => openQuickCommandSheet(active);
    pageEl.querySelectorAll('[data-cat-tab]').forEach((b) => {
      b.onclick = () => {
        store.prefs.activeCmdCat = b.getAttribute('data-cat-tab');
        saveKey(store, 'prefs');
        render();
      };
    });
    pageEl.querySelectorAll('[data-qcmd-id]').forEach((b) => {
      b.onclick = () => {
        const id = b.getAttribute('data-qcmd-id');
        const cmd = visibleCmds.find((c) => c.id === id);
        if (cmd) triggerTemplateCommand(active, cmd);
      };
    });
    pageEl.querySelectorAll('[data-seq]').forEach((b) => {
      b.onclick = () => sendTermCommand(active, b.getAttribute('data-seq'));
    });
    $('#btnHistUp').onclick = () => {
      const h = active.history || [];
      if (!h.length) return toast('暂无历史命令');
      active.histIdx = Math.max(0, (active.histIdx ?? h.length) - 1);
      const inp = $('#termInp');
      if (inp) {
        inp.value = h[active.histIdx] || '';
        inp.focus();
      }
    };
    $('#btnHistDn').onclick = () => {
      const h = active.history || [];
      if (!h.length) return;
      active.histIdx = Math.min(h.length, (active.histIdx ?? h.length) + 1);
      const inp = $('#termInp');
      if (inp) {
        inp.value = h[active.histIdx] || '';
        inp.focus();
      }
    };
    $('#termForm').onsubmit = (e) => {
      e.preventDefault();
      if (!active.online) {
        void reconnectTerminal(active);
        return;
      }
      const inp = $('#termInp');
      const v = inp.value;
      if (!v.trim()) {
        inp.value = '';
        sendTermCommand(active, active.protocol === 'ssh' ? '\r' : '\r\n', '');
        return;
      }
      executeTermCommand(active, v, {
        onSent: () => {
          const cur = $('#termInp');
          if (cur && cur.value === v) cur.value = '';
        },
      });
    };
  }
}

function renderViewer(doc) {
  const tabsHtml = `
    <div class="viewerDocTabs">
      ${state.openDocs
        .map(
          (d) => `<span class="docPill ${d.id === doc.id ? 'active' : ''}" data-sw-doc="${esc(d.id)}">
            <span>${esc(d.name)}</span>
            <button type="button" class="tabX" data-x-doc="${esc(d.id)}" aria-label="关闭文档">×</button>
          </span>`,
        )
        .join('')}
    </div>
  `;

  if (doc.kind === 'log') {
    const bmKey = doc.remotePath || doc.name;
    const bmSet = new Set(store.bookmarks[bmKey] || []);
    const q = doc.searchQuery.trim();
    const total = doc.totalRows || 0;
    const pageStart = doc.pageStart || 0;
    const pageEnd = Math.min(total, pageStart + doc.rows.length);

    let hlRe = null;
    if (q) {
      try {
        hlRe = new RegExp(
          doc.searchRegex ? `(${q})` : `(${q.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')})`,
          'ig',
        );
      } catch {
        hlRe = null;
      }
    }

    pageEl.innerHTML = `
      <div class="viewerHead">
        ${tabsHtml}
        <div class="viewerTop">
          <button type="button" class="iconBtn" id="vwBack" aria-label="返回文件页">${icon('back', 19)}</button>
          <div class="viewerTitle">
            <strong>${esc(doc.name)}</strong>
            <small>${doc.lines} 行 · ${fmtSize(doc.size)} · 书签 ${bmSet.size}${doc.filterToken ? ` · 筛选 ${doc.filterCount} 行` : ''}</small>
          </div>
          ${doc.remote ? `<button type="button" class="chipToggle ${doc.following ? 'on' : ''}" id="vwTail">Tail</button>` : ''}
          <button type="button" class="chipToggle ${store.prefs.logWrap ? 'on' : ''}" id="vwWrap">换行</button>
          <button type="button" class="chipToggle" id="vwFont">A</button>
          <button type="button" class="iconBtn danger" id="vwClose" aria-label="关闭文档">${icon('close', 18)}</button>
        </div>
        <form class="searchBar" id="vwSearchForm">
          <input id="vwSearchInp" placeholder="搜索日志关键词或正则…" value="${esc(doc.searchQuery)}" />
          <button type="button" class="chipToggle ${doc.searchRegex ? 'on' : ''}" id="vwRegex">.*</button>
          <button type="submit" class="chipToggle ${doc.filterToken ? 'on' : ''}" id="vwFilterBtn">筛选</button>
          ${doc.filterToken ? `<button type="button" class="chipToggle" id="vwClearFlt">清除</button>` : ''}
        </form>
      </div>
      <div class="logLines ${store.prefs.logWrap ? 'wrap' : ''}" id="logLines" style="font-size:${store.prefs.logFontSize}px">
        ${
          doc.rows.length
            ? doc.rows
                .map((r) => {
                  const bm = bmSet.has(r.line);
                  let html = esc(r.text);
                  if (hlRe) html = html.replace(hlRe, '<mark class="hl">$1</mark>');
                  return `<div class="logRow ${bm ? 'bookmarked' : ''}" data-ln="${r.line}">
                    <span class="ln">${bm ? '★' : ''}${r.line}</span>
                    <span class="lt">${html}</span>
                  </div>`;
                })
                .join('')
            : `<div style="padding:24px;text-align:center;" class="muted">无显示行</div>`
        }
      </div>
      <div class="zoomHud" id="zoomHud">${Number(store.prefs.logFontSize).toFixed(1)}px</div>
      <div class="pagerBar">
        <button type="button" class="pillBtn ghost" id="pgPrev" ${pageStart <= 0 ? 'disabled' : ''}>上一页</button>
        <span class="muted">${total ? `${pageStart + 1}–${pageEnd} / ${total}` : '0 行'}</span>
        <div style="display:flex;gap:5px;">
          <button type="button" class="pillBtn ghost" id="pgEnd" ${pageEnd >= total ? 'disabled' : ''}>末尾</button>
          <button type="button" class="pillBtn soft" id="pgNext" ${pageEnd >= total ? 'disabled' : ''}>下一页</button>
        </div>
      </div>
    `;

    $('#vwWrap').onclick = () => {
      store.prefs.logWrap = !store.prefs.logWrap;
      saveKey(store, 'prefs');
      render();
    };
    $('#vwFont').onclick = () => {
      store.prefs.logFontSize = store.prefs.logFontSize >= 15 ? 10.5 : store.prefs.logFontSize + 1.5;
      saveKey(store, 'prefs');
      render();
      showZoomHud(store.prefs.logFontSize);
    };
    const logEl = $('#logLines');
    attachPinchZoom(
      logEl,
      () => Number(store.prefs.logFontSize || 12),
      (next) => {
        store.prefs.logFontSize = next;
        if (logEl) logEl.style.fontSize = `${next}px`;
      },
      () => saveKey(store, 'prefs'),
    );
    if ($('#vwTail')) {
      $('#vwTail').onclick = async () => {
        try {
          const next = !doc.following;
          await invoke('doc_follow', { id: doc.id, enabled: next });
          doc.following = next;
          toast(next ? '已开启实时跟踪 (Tail)' : '已停止实时跟踪');
          render();
        } catch (err) {
          toast(err.message);
        }
      };
    }
    $('#vwRegex').onclick = () => {
      doc.searchRegex = !doc.searchRegex;
      render();
    };
    if ($('#vwClearFlt')) {
      $('#vwClearFlt').onclick = async () => {
        await invoke('doc_clear_filter', { id: doc.id }).catch(() => {});
        doc.filterToken = '';
        doc.filterCount = 0;
        doc.searchQuery = '';
        doc.pageStart = 0;
        await loadLogPage(doc);
      };
    }
    $('#vwSearchForm').onsubmit = async (e) => {
      e.preventDefault();
      const qVal = $('#vwSearchInp').value.trim();
      doc.searchQuery = qVal;
      if (!qVal) {
        await invoke('doc_clear_filter', { id: doc.id }).catch(() => {});
        doc.filterToken = '';
        doc.pageStart = 0;
        return loadLogPage(doc);
      }
      toast('正在全文检索…');
      try {
        const res = await invoke('doc_search', {
          id: doc.id,
          query: qVal,
          regex: doc.searchRegex,
          caseSensitive: false,
          filterMode: true,
        });
        doc.filterToken = res.filterToken || '';
        doc.filterCount = res.filterCount || 0;
        doc.pageStart = 0;
        toast(`匹配 ${res.count} 行`);
        await loadLogPage(doc);
      } catch (err) {
        toast(err.message);
      }
    };
    $('#pgPrev').onclick = () => {
      doc.pageStart = Math.max(0, pageStart - 200);
      void loadLogPage(doc);
    };
    $('#pgNext').onclick = () => {
      doc.pageStart = Math.min(Math.max(0, total - 1), pageStart + 200);
      void loadLogPage(doc);
    };
    $('#pgEnd').onclick = () => {
      doc.pageStart = Math.max(0, total - 200);
      void loadLogPage(doc);
    };
    pageEl.querySelectorAll('.ln').forEach((el) => {
      el.onclick = () => {
        const ln = Number(el.parentElement.getAttribute('data-ln'));
        if (bmSet.has(ln)) bmSet.delete(ln);
        else bmSet.add(ln);
        store.bookmarks[bmKey] = [...bmSet].sort((a, b) => a - b);
        saveKey(store, 'bookmarks');
        render();
      };
    });
  } else if (doc.kind === 'pcap') {
    const data = doc.pcapData;
    const summary = data?.summary;
    const rows = data?.rows || [];
    const protos = ['ALL', ...Object.keys(summary?.protocols || {}).slice(0, 6)];

    pageEl.innerHTML = `
      <div class="viewerHead">
        ${tabsHtml}
        <div class="viewerTop">
          <button type="button" class="iconBtn" id="vwBack" aria-label="返回文件页">${icon('back', 19)}</button>
          <div class="viewerTitle">
            <strong>${esc(doc.name)}</strong>
            <small>${summary ? `${summary.format} · ${summary.packetCount} 包 · 异常 ${summary.analysis?.total || 0}` : '加载中…'}</small>
          </div>
          <button type="button" class="iconBtn danger" id="vwClose" aria-label="关闭文档">${icon('close', 18)}</button>
        </div>
        ${
          summary
            ? `
          <div class="statGrid">
            <div class="statBox"><b>${summary.packetCount}</b><small>总数据包</small></div>
            <div class="statBox"><b style="color:var(--amber)">${summary.analysis?.warnings || 0}</b><small>告警</small></div>
            <div class="statBox"><b style="color:var(--bad)">${summary.analysis?.errors || 0}</b><small>错误</small></div>
          </div>
          <div class="favStrip">
            ${protos.map((pr) => `<button type="button" class="chipToggle ${doc.pcapProto === pr ? 'on' : ''}" data-pp="${esc(pr)}">${pr === 'ALL' ? '全部协议' : esc(pr)}</button>`).join('')}
            <button type="button" class="chipToggle ${doc.pcapIssueOnly ? 'on' : ''}" id="ppIssue">仅看异常</button>
          </div>
        `
            : ''
        }
      </div>
      <div style="flex:1;overflow-y:auto;background:var(--paper);">
        ${
          rows.length
            ? rows
                .map((p) => {
                  const expanded = doc.pcapExpanded === p.number && doc.pcapDetail;
                  const issue = p.issues?.[0];
                  return `
                    <div class="pktItem" data-pno="${p.number}">
                      <div class="pktTop">
                        <span>#${p.number} · ${esc(p.protocol)} · ${p.length}B</span>
                        ${issue ? `<span class="tagChip bad">${esc(issue.label)}</span>` : `<span class="tagChip">${p.relativeTime != null ? p.relativeTime.toFixed(3) + 's' : ''}</span>`}
                      </div>
                      <div class="pktSub">${esc(p.source)} → ${esc(p.destination)}</div>
                      <div style="font-size:12px;margin-top:2px;">${esc(p.info)}</div>
                      ${
                        expanded
                          ? `<div class="pktDetail">${esc(
                              (doc.pcapDetail.layers || [])
                                .map((l) => `${l.name}: ${(l.fields || []).map((f) => `${f.name}=${f.value}`).join(', ')}`)
                                .join('\n') +
                                '\n\n' +
                                (doc.pcapDetail.hex || ''),
                            )}</div>`
                          : ''
                      }
                    </div>
                  `;
                })
                .join('')
            : `<div style="padding:24px;text-align:center;" class="muted">无匹配数据包</div>`
        }
      </div>
    `;
    pageEl.querySelectorAll('[data-pp]').forEach((b) => {
      b.onclick = () => {
        doc.pcapProto = b.getAttribute('data-pp');
        doc.pcapOffset = 0;
        void loadPcapPage(doc);
      };
    });
    if ($('#ppIssue')) {
      $('#ppIssue').onclick = () => {
        doc.pcapIssueOnly = !doc.pcapIssueOnly;
        doc.pcapOffset = 0;
        void loadPcapPage(doc);
      };
    }
    pageEl.querySelectorAll('[data-pno]').forEach((el) => {
      el.onclick = async () => {
        const num = Number(el.getAttribute('data-pno'));
        if (doc.pcapExpanded === num) {
          doc.pcapExpanded = 0;
          doc.pcapDetail = null;
          render();
          return;
        }
        try {
          doc.pcapDetail = await invoke('doc_pcap_detail', { id: doc.id, number: num });
          doc.pcapExpanded = num;
          render();
        } catch (err) {
          toast(err.message);
        }
      };
    });
  } else {
    // SQLite viewer
    const data = doc.sqlData;
    const tables = data?.tables || [];
    const cols = data?.columns || [];
    const rows = data?.rows || [];
    pageEl.innerHTML = `
      <div class="viewerHead">
        ${tabsHtml}
        <div class="viewerTop">
          <button type="button" class="iconBtn" id="vwBack" aria-label="返回文件页">${icon('back', 19)}</button>
          <div class="viewerTitle">
            <strong>${esc(doc.name)}</strong>
            <small>SQLite 只读 · ${tables.length} 张表${data?.total != null ? ` · 共 ${data.total} 行` : ''}</small>
          </div>
          <button type="button" class="iconBtn danger" id="vwClose" aria-label="关闭文档">${icon('close', 18)}</button>
        </div>
        <div style="display:flex;gap:6px;">
          <select id="sqlSel" style="border:1px solid var(--line);background:var(--field);border-radius:9px;padding:5px 8px;font-size:12px;">
            ${tables.map((t) => `<option value="${esc(t.name)}" ${doc.sqlTable === t.name ? 'selected' : ''}>${esc(t.name)}</option>`).join('')}
          </select>
          <form class="searchBar" id="sqlSearchForm" style="flex:1;">
            <input id="sqlQ" placeholder="筛选行内容…" value="${esc(doc.sqlQuery)}" />
            <button type="submit" class="chipToggle">查</button>
          </form>
        </div>
      </div>
      <div class="sqlTableWrap">
        <table class="sqlTable">
          <thead><tr>${cols.map((c) => `<th>${esc(c.name)}</th>`).join('')}</tr></thead>
          <tbody>${rows.map((r) => `<tr>${cols.map((c) => `<td>${esc(r[c.name] ?? '')}</td>`).join('')}</tr>`).join('')}</tbody>
        </table>
      </div>
    `;
    $('#sqlSel').onchange = (e) => {
      doc.sqlTable = e.target.value;
      doc.sqlOffset = 0;
      void loadSqlitePage(doc);
    };
    $('#sqlSearchForm').onsubmit = (e) => {
      e.preventDefault();
      doc.sqlQuery = $('#sqlQ').value.trim();
      doc.sqlOffset = 0;
      void loadSqlitePage(doc);
    };
  }

  $('#vwBack').onclick = () => {
    state.activeDocId = null;
    state.tab = 'files';
    applyOrientation();
    render();
  };
  $('#vwClose').onclick = () => void closeDoc(doc.id);
  pageEl.querySelectorAll('[data-sw-doc]').forEach((el) => {
    el.onclick = (e) => {
      if (e.target.closest('[data-x-doc]')) return;
      state.activeDocId = el.getAttribute('data-sw-doc');
      render();
    };
  });
  pageEl.querySelectorAll('[data-x-doc]').forEach((b) => {
    b.onclick = (e) => {
      e.stopPropagation();
      void closeDoc(b.getAttribute('data-x-doc'));
    };
  });
}

function renderSettings() {
  pageEl.innerHTML = `
    <div class="scrollPage">
      <div class="fileList">
        <div class="fileRow" id="setImpCfg"><span class="fileBadge fb-dir">IMP</span><div class="fileMeta"><div class="fileName">导入桌面端连接配置</div><div class="fileSub">兼容 ssh-log-viewer-connection-config JSON v1</div></div><span>›</span></div>
        <div class="fileRow" id="setExpCfg"><span class="fileBadge fb-dir">EXP</span><div class="fileMeta"><div class="fileName">复制导出连接配置 JSON</div><div class="fileSub">不含明文密码，可直接导入桌面端</div></div><span>复制</span></div>
        <div class="fileRow" id="setImpCmd"><span class="fileBadge fb-pcap">CMD</span><div class="fileMeta"><div class="fileName">导入桌面常用命令分组</div><div class="fileSub">当前 ${store.cmdGroups.length} 个分组</div></div><span>›</span></div>
        <div class="fileRow" id="setTheme"><span class="fileBadge fb-log">UI</span><div class="fileMeta"><div class="fileName">深浅色主题</div><div class="fileSub">当前：${store.prefs.dark ? '深色模式' : '浅色模式'}</div></div><span>切换</span></div>
        <div class="fileRow" id="setUpd"><span class="fileBadge fb-gz">UPD</span><div class="fileMeta"><div class="fileName">检查 Android 更新</div><div class="fileSub">独立更新通道 /ssh-log-viewer/android/latest.json</div></div><span>检查</span></div>
      </div>

      <div class="fileList">
        <div class="fileRow" id="setCloseDocs"><span class="fileBadge fb-log">DOC</span><div class="fileMeta"><div class="fileName">关闭全部已打开文档 (${state.openDocs.length})</div><div class="fileSub">立即释放日志索引、Follow 轮询与临时缓存</div></div><span style="color:var(--bad);font-weight:600;">关闭</span></div>
        <div class="fileRow" id="setCloseTerms"><span class="fileBadge fb-pcap">TRM</span><div class="fileMeta"><div class="fileName">断开并关闭全部终端 (${state.termSessions.length})</div><div class="fileSub">结束全部 SSH / Telnet / Web 会话</div></div><span style="color:var(--bad);font-weight:600;">断开</span></div>
        <div class="fileRow" id="setClearCache"><span class="fileBadge fb-db">MEM</span><div class="fileMeta"><div class="fileName">清理所有本地缓存文件</div><div class="fileSub">清空已下载、已解压与保存的终端日志</div></div><span style="color:var(--bad);font-weight:600;">清理</span></div>
      </div>

      <p class="sheetMsg" style="padding:0 4px;">
        Log Viewer Android 基于纯 Rust + Tauri v2 原生后端构建。登录密码默认仅限当前会话使用，不落盘明文。物理串口功能仅在桌面端提供。
      </p>
    </div>
  `;

  $('#setImpCfg').onclick = handleImportDesktopConfig;
  $('#setExpCfg').onclick = () => {
    const jsonText = exportDesktopConfig(store);
    if (android?.copyText?.(jsonText)) toast('已复制连接配置 JSON 到剪贴板');
    else navigator.clipboard?.writeText(jsonText).then(() => toast('已复制连接配置 JSON')).catch(() => toast('复制失败'));
  };
  $('#setImpCmd').onclick = handleImportCommandGroups;
  $('#setTheme').onclick = () => {
    store.prefs.dark = !store.prefs.dark;
    saveKey(store, 'prefs');
    applyTheme();
    render();
  };
  $('#setUpd').onclick = () => updater.checkManual();
  $('#setCloseDocs').onclick = async () => {
    await invoke('doc_close_all').catch(() => {});
    state.openDocs = [];
    state.activeDocId = null;
    toast('已关闭全部文档');
    render();
  };
  $('#setCloseTerms').onclick = async () => {
    await invoke('term_close_all').catch(() => {});
    state.termSessions = [];
    state.activeTermId = null;
    toast('已断开并关闭全部终端');
    render();
  };
  $('#setClearCache').onclick = async () => {
    try {
      const freed = await invoke('doc_clear_cache');
      state.openDocs = [];
      state.activeDocId = null;
      state.cachedFiles = [];
      toast(`已清理 ${fmtSize(freed)} 缓存`);
      render();
    } catch (err) {
      toast(err.message);
    }
  };
}

function render() {
  renderHeader();
  renderNav();
  const activeDoc = state.openDocs.find((d) => d.id === state.activeDocId);
  if (activeDoc) renderViewer(activeDoc);
  else if (state.tab === 'connect') renderConnect();
  else if (state.tab === 'files') renderFiles();
  else if (state.tab === 'terminal') renderTerminal();
  else renderSettings();
}

// === Android Back & Orientation Hooks ===
window.lvBack = () => {
  if (!overlayEl.hidden) {
    if (!state.sheetDismissable) return true;
    if (state.sheetDismiss && state.sheetDismiss() === false) return true;
    closeSheet();
    return true;
  }
  if (state.tab === 'terminal' && state.termImmersive) {
    state.termImmersive = false;
    applyOrientation();
    render();
    return true;
  }
  if (state.activeDocId) {
    const doc = state.openDocs.find((d) => d.id === state.activeDocId);
    if (doc && (doc.filterToken || doc.searchQuery)) {
      invoke('doc_clear_filter', { id: doc.id }).catch(() => {});
      doc.filterToken = '';
      doc.searchQuery = '';
      doc.pageStart = 0;
      void loadLogPage(doc);
      return true;
    }
    state.activeDocId = null;
    state.tab = 'files';
    applyOrientation();
    render();
    return true;
  }
  if (state.tab !== 'connect') {
    state.tab = 'connect';
    applyTheme();
    applyOrientation();
    render();
    return true;
  }
  return false;
};

window.lvOrientationChange = () => {
  applyOrientation();
  render();
};

const onResize = () => {
  const next = detectLandscape();
  if (next !== state.landscape) {
    applyOrientation();
    render();
  }
};
window.addEventListener('resize', onResize);

window.addEventListener('beforeunload', () => {
  window.removeEventListener('resize', onResize);
  if (unlistenBackend) {
    unlistenBackend();
    unlistenBackend = null;
  }
  updater.close();
  clearTimeout(toastTimer);
  clearTimeout(zoomHudTimer);
  delete window.lvBack;
  delete window.lvOrientationChange;
  delete window.lvHostAccess;
  delete window.lvFilePicked;
});

applyTheme();
applyOrientation();
render();
void initBackendEvents();
updater.start();
