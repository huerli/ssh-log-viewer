// Only publish named, approved Web Telnet service origins from local config.ini.
// Never copy config.ini, credentials, or tokens into Android projects or APKs.
import { existsSync, readFileSync } from 'node:fs';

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

export function presetNodes(file) {
  if (!file || !existsSync(file)) return [];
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
  return Array.from(selected.values(), (name) => {
    if (!origins.has(name)) throw Error('未配置安卓预置 Web 节点 ' + name);
    return { name, url: origins.get(name) };
  });
}
