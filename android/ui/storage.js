// Local persistence for nodes, jump hosts, command groups, bookmarks and preferences.
// Passwords are not persisted by default; desktop JSON v1 import/export is fully compatible.

const KEYS = {
  sshProfiles: 'lv.mobile.sshProfiles.v1',
  jumpProfiles: 'lv.mobile.jumpProfiles.v1',
  telnetNodes: 'lv.mobile.telnetNodes.v1',
  webNodes: 'lv.mobile.webNodes.v1',
  presetUsers: 'lv.mobile.presetUsers.v1',
  cmdGroups: 'lv.mobile.cmdGroups.v2',
  cmdGroupsLegacy: 'lv.mobile.cmdGroups.v1',
  favPaths: 'lv.mobile.favPaths.v1',
  bookmarks: 'lv.mobile.bookmarks.v1',
  prefs: 'lv.mobile.prefs.v1',
};

function readJson(key, fallback) {
  try {
    const raw = localStorage.getItem(key);
    return raw ? JSON.parse(raw) : fallback;
  } catch {
    return fallback;
  }
}

function writeJson(key, value) {
  try {
    localStorage.setItem(key, JSON.stringify(value));
  } catch {
    // Ignore quota errors
  }
}

export function uid() {
  return 'id_' + Date.now().toString(36) + '_' + Math.random().toString(36).slice(2, 8);
}

export function loadStore() {
  const defaultCmds = [
    {
      id: 'cat_query',
      name: '设备查询',
      commands: [
        { id: 'bi_1', name: 'dev-get-info', text: 'dev-get-info', confirm: false },
        { id: 'bi_2', name: 'net-link 7', text: 'net-link 7', confirm: false },
        { id: 'bi_4', name: 'system config running', text: 'system config running', confirm: false },
      ],
    },
    {
      id: 'cat_debug',
      name: '调试控制',
      commands: [
        { id: 'bi_3', name: 'debug gps in on', text: 'debug gps in on', confirm: false },
        { id: 'bi_6', name: 'debug all off', text: 'debug all off', confirm: false },
      ],
    },
    {
      id: 'cat_maint',
      name: '系统维护',
      commands: [
        { id: 'bi_5', name: 'montest reboot', text: 'montest reboot', confirm: true },
      ],
    },
  ];
  let cmdGroups = readJson(KEYS.cmdGroups, null);
  if (!Array.isArray(cmdGroups) || !cmdGroups.length) {
    cmdGroups = defaultCmds;
    const legacy = readJson(KEYS.cmdGroupsLegacy, []);
    if (Array.isArray(legacy) && legacy.length) {
      const oldDefaultIds = new Set(['c1', 'c2', 'c3', 'c4', 'c5']);
      const extraGroups = [];
      for (const g of legacy) {
        if (!g || !Array.isArray(g.commands)) continue;
        const custom = g.commands.filter((c) => c && !oldDefaultIds.has(c.id));
        if (custom.length) {
          if (g.id === 'default') extraGroups.push({ id: uid(), name: '自定义', commands: custom });
          else extraGroups.push({ ...g, commands: custom });
        }
      }
      if (extraGroups.length) cmdGroups.push(...extraGroups);
    }
    writeJson(KEYS.cmdGroups, cmdGroups);
  } else {
    let migrated = false;
    const hasNewBuiltins = cmdGroups.some(
      (g) => g && (g.id === 'cat_query' || g.id === 'cat_debug' || g.id === 'cat_maint'),
    );
    const defaultIdx = cmdGroups.findIndex((g) => g && g.id === 'default');
    if (!hasNewBuiltins && defaultIdx >= 0) {
      const defGroup = cmdGroups[defaultIdx];
      const queryIds = new Set(['bi_1', 'bi_2', 'bi_4']);
      const debugIds = new Set(['bi_3', 'bi_6']);
      const maintIds = new Set(['bi_5']);
      const qCmds = [];
      const dCmds = [];
      const mCmds = [];
      const customCmds = [];
      for (const c of defGroup.commands || []) {
        if (!c) continue;
        const norm = typeof c.text === 'string' ? c.text.trim().toLowerCase() : '';
        if (maintIds.has(c.id) || norm === 'montest reboot') {
          mCmds.push({ ...c, confirm: typeof c.confirm === 'boolean' ? c.confirm : true });
        } else if (queryIds.has(c.id)) {
          qCmds.push({ ...c, confirm: Boolean(c.confirm) });
        } else if (debugIds.has(c.id)) {
          dCmds.push({ ...c, confirm: Boolean(c.confirm) });
        } else {
          customCmds.push(c);
        }
      }
      const nextBuiltins = [];
      if (qCmds.length) nextBuiltins.push({ id: 'cat_query', name: '设备查询', commands: qCmds });
      if (dCmds.length) nextBuiltins.push({ id: 'cat_debug', name: '调试控制', commands: dCmds });
      if (mCmds.length) nextBuiltins.push({ id: 'cat_maint', name: '系统维护', commands: mCmds });
      if (customCmds.length) nextBuiltins.push({ id: 'cat_custom', name: '自定义', commands: customCmds });
      if (nextBuiltins.length) {
        cmdGroups.splice(defaultIdx, 1, ...nextBuiltins);
        migrated = true;
      }
    }
    for (const g of cmdGroups) {
      if (!g || !Array.isArray(g.commands)) continue;
      for (const c of g.commands) {
        if (!c || typeof c.confirm === 'boolean') continue;
        const norm = typeof c.text === 'string' ? c.text.trim().toLowerCase() : '';
        if (c.id === 'bi_5' || norm === 'montest reboot') {
          c.confirm = true;
          migrated = true;
        }
      }
    }
    if (migrated) writeJson(KEYS.cmdGroups, cmdGroups);
  }
  return {
    sshProfiles: readJson(KEYS.sshProfiles, []),
    jumpProfiles: readJson(KEYS.jumpProfiles, []),
    telnetNodes: readJson(KEYS.telnetNodes, []),
    webNodes: readJson(KEYS.webNodes, []),
    presetUsers: readJson(KEYS.presetUsers, {}),
    cmdGroups,
    favPaths: readJson(KEYS.favPaths, ['/system/log', '/var/log']),
    bookmarks: readJson(KEYS.bookmarks, {}),
    prefs: Object.assign(
      {
        dark: false,
        logFontSize: 12,
        logWrap: false,
        termFontSize: 10.5,
        termWrap: false,
        localEcho: { ssh: false, telnet: true, web: true },
        dangerCmdGuard: true,
        activeCmdCat: 'cat_query',
      },
      readJson(KEYS.prefs, {}),
    ),
  };
}

export function saveKey(store, field) {
  if (KEYS[field]) writeJson(KEYS[field], store[field]);
}

function reqStr(v, label, max = 2048) {
  if (typeof v !== 'string' || !v.trim() || v.length > max) throw new Error(`${label}格式无效`);
  return v.trim();
}

function reqPort(v, label) {
  const p = Number(v);
  if (!Number.isInteger(p) || p < 1 || p > 65535) throw new Error(`${label}端口无效`);
  return p;
}

/** Parses desktop `ssh-log-viewer-connection-config` JSON v1 (no plaintext passwords). */
export function parseDesktopConfig(text) {
  const data = JSON.parse(text);
  if (!data || typeof data !== 'object' || data.format !== 'ssh-log-viewer-connection-config' || data.version !== 1) {
    throw new Error('不支持的配置文件格式（需要桌面端导出的登录配置 JSON v1）');
  }
  const jumps = Array.isArray(data.sshJumpProfiles) ? data.sshJumpProfiles : [];
  const profiles = Array.isArray(data.sshProfiles) ? data.sshProfiles : [];
  const direct = Array.isArray(data.directTelnetNodes) ? data.directTelnetNodes : [];
  const web = Array.isArray(data.webTelnetNodes) ? data.webTelnetNodes : [];
  if ([jumps, profiles, direct, web].some((arr) => arr.length > 200)) {
    throw new Error('单个分组最多支持 200 条记录');
  }
  return {
    jumpProfiles: jumps.map((j, i) => ({
      name: reqStr(j.name || `跳板机-${i + 1}`, '跳板机名称', 200),
      enabled: true,
      host: reqStr(j.host, `跳板机 ${i + 1} 主机`),
      port: reqPort(j.port ?? 22, `跳板机 ${i + 1}`),
      username: reqStr(j.username, `跳板机 ${i + 1} 用户名`),
      auth: j.auth === 'key' ? 'key' : 'password',
    })),
    sshProfiles: profiles.map((p, i) => ({
      name: reqStr(p.name, `SSH 节点 ${i + 1} 名称`, 200),
      host: reqStr(p.host, `SSH 节点 ${i + 1} 主机`),
      port: reqPort(p.port ?? 22, `SSH 节点 ${i + 1}`),
      username: reqStr(p.username, `SSH 节点 ${i + 1} 用户名`),
      auth: p.auth === 'key' ? 'key' : 'password',
      jumpName: typeof p.jumpName === 'string' && p.jumpName.trim() ? p.jumpName.trim() : '',
    })),
    telnetNodes: direct.map((d, i) => ({
      id: uid(),
      name: typeof d.name === 'string' && d.name.trim() ? d.name.trim().slice(0, 200) : `${d.host}:${d.port}`,
      host: reqStr(d.host, `Telnet 节点 ${i + 1} 主机`),
      port: reqPort(d.port ?? 23, `Telnet 节点 ${i + 1}`),
      keepaliveInterval: Number.isInteger(d.keepaliveInterval) ? d.keepaliveInterval : 0,
      keepaliveText: typeof d.keepaliveText === 'string' ? d.keepaliveText : '',
    })),
    webNodes: web.map((w, i) => ({
      id: uid(),
      name: typeof w.name === 'string' && w.name.trim() ? w.name.trim().slice(0, 200) : w.address,
      address: reqStr(w.address, `Web 节点 ${i + 1} 地址`),
      username: reqStr(w.username, `Web 节点 ${i + 1} 用户名`),
    })),
  };
}

export function exportDesktopConfig(store) {
  return JSON.stringify(
    {
      format: 'ssh-log-viewer-connection-config',
      version: 1,
      exportedAt: new Date().toISOString(),
      sshProfiles: store.sshProfiles.map((p) => ({
        name: p.name,
        host: p.host,
        port: p.port,
        username: p.username,
        auth: p.auth || 'password',
        keyPath: '',
        rememberPassword: false,
        ...(p.jumpName ? { jumpName: p.jumpName } : {}),
      })),
      sshJumpProfiles: store.jumpProfiles.map((j) => ({
        name: j.name,
        enabled: true,
        host: j.host,
        port: j.port,
        username: j.username,
        auth: j.auth || 'password',
        keyPath: '',
        rememberPassword: false,
      })),
      directTelnetNodes: store.telnetNodes.map((t) => ({
        name: t.name,
        host: t.host,
        port: t.port,
        ...(t.keepaliveInterval ? { keepaliveInterval: t.keepaliveInterval } : {}),
        ...(t.keepaliveText ? { keepaliveText: t.keepaliveText } : {}),
      })),
      webTelnetNodes: store.webNodes.map((w) => ({
        name: w.name,
        address: w.address,
        username: w.username,
        rememberPassword: false,
      })),
    },
    null,
    2,
  );
}

export function parseCommandGroupsJson(text) {
  const data = JSON.parse(text);
  const groups = Array.isArray(data) ? data : data?.groups;
  if (!Array.isArray(groups) || !groups.length || groups.length > 200) {
    throw new Error('文件须包含 1–200 个命令分组');
  }
  return groups.map((g) => {
    if (!g || typeof g.name !== 'string' || !g.name.trim() || !Array.isArray(g.commands)) {
      throw new Error('命令分组格式无效');
    }
    return {
      id: uid(),
      name: g.name.trim().slice(0, 80),
      commands: g.commands
        .filter((c) => c && typeof c.name === 'string' && c.name.trim() && typeof c.text === 'string' && c.text.trim())
        .slice(0, 200)
        .map((c) => ({
          id: uid(),
          name: c.name.trim().slice(0, 80),
          text: c.text,
          confirm: Boolean(c.confirm),
        })),
    };
  });
}

export function commandVariables(text) {
  return [...new Set([...String(text).matchAll(/\{\{\s*([^{}]+?)\s*\}\}/g)].map((m) => m[1].trim()))];
}

export function renderCommand(text, values) {
  return String(text).replace(/\{\{\s*([^{}]+?)\s*\}\}/g, (_m, label) => {
    const val = values[label.trim()];
    if (typeof val !== 'string' || !val.trim()) throw new Error('请填写变量：' + label.trim());
    if (/[\r\n\x00]/.test(val)) throw new Error('变量不能包含换行或空字符');
    return val;
  });
}
