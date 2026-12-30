import type { TerminalSeed } from './session-context';

export type DirectDraft = {
  name: string;
  host: string;
  port: number;
  sshProfile?: string;
  keepaliveInterval?: number;
  keepaliveText?: string;
};
export type DirectNode = DirectDraft & { id: string };
export type WebNode = { id: string; name: string; address: string; username: string; rememberPassword?: boolean; sshByDevice?: Record<string, string> };
export const telnetNodesChanged = 'telnet-nodes-changed';

function storedArray<T>(key: string, guard: (value: unknown) => value is T): T[] {
  try { const value: unknown = JSON.parse(localStorage.getItem(key) || '[]'); return Array.isArray(value) ? value.filter(guard) : []; } catch { return []; }
}
function isDirectNode(value: unknown): value is DirectNode {
  if (!value || typeof value !== 'object') return false;
  const node = value as Record<string, unknown>;
  return typeof node.id === 'string' && typeof node.name === 'string' && typeof node.host === 'string' && !!node.host.trim() && Number.isInteger(node.port) && Number(node.port) >= 1 && Number(node.port) <= 65535;
}
function isWebNode(value: unknown): value is WebNode {
  if (!value || typeof value !== 'object') return false;
  const node = value as Record<string, unknown>;
  return typeof node.id === 'string' && typeof node.name === 'string' && typeof node.address === 'string' && !!node.address.trim() && typeof node.username === 'string' && !!node.username.trim();
}
export function readDirectNodes() { return storedArray('direct-telnet-nodes', isDirectNode); }
export function readWebNodes() { return storedArray('web-telnet-nodes', isWebNode); }

// Resolve the saved binding for the actual terminal, never the sidebar's next selection.
export function linkedProfile(target: TerminalSeed): string | undefined {
  if (!target.nodeId) return;
  if (!target.webMode) {
    const node = readDirectNodes().find(n => n.id === target.nodeId && n.host === target.host && n.port === target.port);
    return typeof node?.sshProfile === 'string' ? node.sshProfile : undefined;
  }
  const node = readWebNodes().find(n => n.id === target.nodeId && n.address === target.webAddress && n.username === target.webUser);
  const name = node?.sshByDevice?.[target.device.trim()];
  return target.device.trim() && typeof name === 'string' ? name : undefined;
}

export function updateSshLinks(previous: string, next?: string) {
  return withWebWrite(() => {
    const direct = readDirectNodes(), web = readWebNodes();
    let directChanged = false, webChanged = false;
    for (const node of direct) if (node.sshProfile === previous) {
      node.sshProfile = next;
      directChanged = true;
    }
    for (const node of web) {
      if (!node.sshByDevice) continue;
      for (const [device, name] of Object.entries(node.sshByDevice)) if (name === previous) {
        if (next) node.sshByDevice[device] = next;
        else delete node.sshByDevice[device];
        webChanged = true;
      }
    }
    if (directChanged) localStorage.setItem('direct-telnet-nodes', JSON.stringify(direct));
    if (webChanged) localStorage.setItem('web-telnet-nodes', JSON.stringify(web));
    if (directChanged || webChanged) window.dispatchEvent(new Event(telnetNodesChanged));
  });
}

export function uniqueTransferName(value: string, used: Set<string>): string {
  const base = value.trim() || '导入配置';
  let candidate = base, suffix = 2;
  while (used.has(candidate)) candidate = `${base} (${suffix++})`;
  used.add(candidate); return candidate;
}

// All terminal tabs share one store. Web Locks also serialize edits across app windows.
let pendingWebWrite = Promise.resolve();
async function withWebWrite(write: () => Promise<void> | void): Promise<void> {
  if (navigator.locks) {
    await navigator.locks.request('ssh-log-viewer.web-telnet-nodes', write);
    return;
  }
  const result = pendingWebWrite.then(write);
  pendingWebWrite = result.then(() => {}, () => {});
  return result;
}

export function appendTelnetNodes(direct: Omit<DirectNode, 'id'>[], web: Omit<WebNode, 'id'>[]) {
  return withWebWrite(() => {
    const existingDirect = readDirectNodes();
    const existingWeb = readWebNodes();
    const directNames = new Set(existingDirect.map(node => node.name.trim()));
    const webNames = new Set(existingWeb.map(node => node.name.trim()));
    const newDirect = direct.map(node => ({ ...node, id: crypto.randomUUID(), name: uniqueTransferName(node.name || node.host + ':' + node.port, directNames) }));
    const newWeb = web.map(node => ({ ...node, id: crypto.randomUUID(), name: uniqueTransferName(node.name || node.address, webNames) }));
    if (newDirect.length) localStorage.setItem('direct-telnet-nodes', JSON.stringify([...existingDirect, ...newDirect]));
    if (newWeb.length) localStorage.setItem('web-telnet-nodes', JSON.stringify([...existingWeb, ...newWeb]));
    window.dispatchEvent(new Event(telnetNodesChanged));
  });
}

type NamedNode = { id: string; name: string };

function checkNode(latest: NamedNode[], id: string, name?: string) {
  const current = latest.find(node => node.id === id);
  if (id && !current) throw new Error('该节点已被删除，请选择其他节点或新增节点。');
  if (name && current?.name.trim() !== name && latest.some(node => node.name.trim() === name)) throw new Error('同类型节点中已存在此名称，请使用其他名称。');
}

function writeNodes<T extends NamedNode>(key: string, latest: T[], id: string, node?: T) {
  const index = latest.findIndex(item => item.id === id);
  checkNode(latest, id, node?.name);
  if (!node && index < 0) throw new Error('请选择要删除的节点。');
  if (!node) latest.splice(index, 1);
  else if (index >= 0) latest[index] = node;
  else latest.push(node);
  localStorage.setItem(key, JSON.stringify(latest));
}

export function updateDirectNode(id: string, node?: DirectNode) {
  writeNodes('direct-telnet-nodes', readDirectNodes(), id, node);
  window.dispatchEvent(new Event(telnetNodesChanged));
}

export function deleteWebNode(id: string) {
  return withWebWrite(() => {
    writeNodes('web-telnet-nodes', readWebNodes(), id);
    window.dispatchEvent(new Event(telnetNodesChanged));
  });
}

export function saveWebNode(id: string, node: WebNode, saveCredentials: () => Promise<unknown>) {
  return withWebWrite(async () => {
    const latest = readWebNodes();
    const previous = latest.find(item => item.id === id);
    writeNodes('web-telnet-nodes', latest, id, node);
    try {
      await saveCredentials();
    } catch (error) {
      // Restore just this entry. Another writer may have added unrelated nodes in the meantime.
      const current = readWebNodes();
      const index = current.findIndex(item => item.id === node.id);
      if (index >= 0 && JSON.stringify(current[index]) === JSON.stringify(node)) {
        if (previous) current[index] = previous;
        else current.splice(index, 1);
        localStorage.setItem('web-telnet-nodes', JSON.stringify(current));
      }
      throw error;
    }
    window.dispatchEvent(new Event(telnetNodesChanged));
  });
}
