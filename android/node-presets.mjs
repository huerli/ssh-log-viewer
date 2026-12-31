// Only publish named, approved Web Telnet service origins from local config.ini.
// Never copy config.ini, credentials, or tokens into projects, APKs, or desktop bundles.
import { existsSync, readFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { join, resolve } from 'node:path';

const selected = new Map([
  ['gt_gw', '广铁机务'],
  ['gt_gdc', '广铁轨道车'],
  ['hsp', '黑石铺'],
  ['cd_gw', '成都机务'],
  ['cd_gdc', '成都轨道车'],
  ['nn_gw', '南宁机务'],
  ['nn_gdc', '南宁轨道车'],
  ['zz_ty', '太原'],
]);

function parseOrigins(file) {
  if (!file || !existsSync(file)) return null;
  const origins = new Map();
  let active;
  for (const line of readFileSync(file, 'utf8').replace(/^\uFEFF/, '').split(/\r?\n/)) {
    const text = line.trim();
    if (text.startsWith('[')) {
      active = selected.get(text.match(/^\[Endpoint:([\w-]+)\]$/)?.[1]);
      continue;
    }
    if (!active) continue;
    const pair = text.match(/^api_url\s*=\s*(.*)$/i);
    if (!pair) continue;
    const address = pair[1].trim();
    if (!/^https?:\/\/[^/?#@\\\s]+\/?$/i.test(address) || !URL.canParse(address))
      throw Error(active + '的服务地址必须是纯 HTTP(S) 地址，不能带账号、路径或参数');
    if (origins.has(active)) throw Error(active + '的服务地址重复');
    origins.set(active, new URL(address).origin);
  }
  if (new Set(origins.values()).size !== origins.size) throw Error('不同节点的服务地址不能相同');
  return origins;
}

export function resolvePresetConfigFile(projectRoot) {
  const candidates = [
    process.env.LV_WEB_NODE_CONFIG,
    process.env.LV_ANDROID_NODE_CONFIG,
    process.env.HIS_ANDROID_NODE_CONFIG,
    resolve(projectRoot, '../his-sim-tools/config.ini'),
    resolve(projectRoot, '../signal_replay_analysis_tool/config.ini'),
    process.platform === 'win32' && process.env.APPDATA
      ? join(process.env.APPDATA, 'his-sim-tools', 'config.ini')
      : '',
    join(homedir(), '.local', 'share', 'his-sim-tools', 'config.ini'),
  ].filter(Boolean);
  return candidates.find((file) => existsSync(file)) || '';
}

export function presetNodes(file) {
  const origins = parseOrigins(file);
  if (!origins) return [];
  return Array.from(selected.values(), (name) => {
    if (!origins.has(name)) throw Error('未配置预置 Web 节点 ' + name);
    return { name, url: origins.get(name) };
  });
}

export function presetWebNodesWithKeys(file) {
  const origins = parseOrigins(file);
  if (!origins) return [];
  return Array.from(selected.entries(), ([key, name]) => {
    if (!origins.has(name)) throw Error('未配置预置 Web 节点 ' + name);
    return { id: `preset-web:${key}`, name, address: origins.get(name) };
  });
}

export function loadDesktopPresetWebNodes(projectRoot) {
  const jsonFile = process.env.LV_WEB_NODE_PRESETS_JSON;
  if (jsonFile && existsSync(jsonFile)) {
    const parsed = JSON.parse(readFileSync(jsonFile, 'utf8'));
    if (!Array.isArray(parsed)) throw Error('LV_WEB_NODE_PRESETS_JSON 必须是节点数组');
    return parsed.map((item) => {
      if (
        !item ||
        typeof item.id !== 'string' ||
        !item.id.startsWith('preset-web:') ||
        typeof item.name !== 'string' ||
        !item.name.trim() ||
        typeof item.address !== 'string' ||
        !/^https?:\/\/[^/?#@\\\s]+\/?$/i.test(item.address.trim()) ||
        !URL.canParse(item.address.trim())
      ) {
        throw Error('预置 Web 节点 JSON 格式无效，仅允许包含 id、name 与纯 HTTP(S) address');
      }
      return { id: item.id, name: item.name.trim(), address: new URL(item.address.trim()).origin };
    });
  }
  const configFile = resolvePresetConfigFile(projectRoot);
  return configFile ? presetWebNodesWithKeys(configFile) : [];
}
