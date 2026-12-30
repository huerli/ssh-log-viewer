import type { SerialNode } from './types';

const storageKey = 'serial-nodes';
const changed = 'serial-nodes-changed';

export const serialFlowLabels = { none: '无流控', hardware: 'RTS/CTS', software: 'XON/XOFF' };
export const serialLineEndings = { CRLF: '\r\n', CR: '\r', LF: '\n', NONE: '' };
export const DEFAULT_KEEPALIVE_INTERVAL = 60;
export const MIN_KEEPALIVE_INTERVAL = 5;
export const MAX_KEEPALIVE_INTERVAL = 3600;
const tempPrefix = 'port:';

export function isValidKeepaliveInterval(value: unknown): value is number {
  return typeof value === 'number' && Number.isInteger(value)
    && value >= MIN_KEEPALIVE_INTERVAL && value <= MAX_KEEPALIVE_INTERVAL;
}

export function isValidKeepaliveText(value: unknown): value is string {
  return typeof value === 'string' && value.length <= 2048 && !/[\r\n]/.test(value);
}

export function normalizeKeepalive(node?: { keepaliveInterval?: number; keepaliveText?: string }) {
  return {
    interval: isValidKeepaliveInterval(node?.keepaliveInterval) ? node!.keepaliveInterval : DEFAULT_KEEPALIVE_INTERVAL,
    text: isValidKeepaliveText(node?.keepaliveText) ? node!.keepaliveText : '',
  };
}

export function serialKeepalivePayload(node: SerialNode): string {
  const { text } = normalizeKeepalive(node);
  const configured = serialLineEndings[node.end];
  // CRLF consoles can treat CR+LF as two submissions; mirror a single physical Enter.
  const end = configured === '\r\n' ? '\r' : configured;
  return text ? text + end : (end || '\r');
}

export function keepaliveTooltip(interval: number, text: string) {
  const content = text ? `“${text}”` : '回车';
  return `空闲 ${interval} 秒无输入时自动发送${content}；手动输入会重置计时，断开后自动关闭`;
}

export function isTempSerialNode(node: SerialNode) {
  return node.id.startsWith(tempPrefix);
}

export function serialPortLabel(port: string) {
  return port.split(/[/\\]/).filter(Boolean).pop() || port;
}

export function makeTempSerialNode(port: string): SerialNode {
  return {
    id: tempPrefix + port,
    name: serialPortLabel(port),
    port,
    baud: 115200,
    bits: 8,
    parity: 'N',
    stop: 1,
    flow: 'none',
    end: 'CRLF',
  };
}

export function serialTabTitle(node: SerialNode) {
  return isTempSerialNode(node) ? `串口 · ${node.port}` : `串口 · ${node.name} · ${node.port}`;
}

export function serialNodeShortParams(node: SerialNode) {
  return `${node.baud} ${node.bits}${node.parity}${node.stop}`;
}

export function serialSummary(node: SerialNode) {
  return [node.baud, node.bits + node.parity + node.stop, serialFlowLabels[node.flow], node.end === 'NONE' ? '无换行' : node.end].join(' · ');
}

function valid(node: SerialNode) {
  return node && typeof node.id === 'string' && !!node.id && typeof node.name === 'string' && !!node.name.trim()
    && [...node.name].length <= 200 && typeof node.port === 'string' && !!node.port.trim()
    && Number.isInteger(node.baud) && node.baud >= 1 && node.baud <= 4_000_000
    && [5, 6, 7, 8].includes(node.bits) && ['N', 'E', 'O'].includes(node.parity)
    && [1, 2].includes(node.stop) && Object.hasOwn(serialFlowLabels, node.flow)
    && Object.hasOwn(serialLineEndings, node.end)
    && (node.keepaliveInterval === undefined || isValidKeepaliveInterval(node.keepaliveInterval))
    && (node.keepaliveText === undefined || isValidKeepaliveText(node.keepaliveText));
}

function storedNodes(): SerialNode[] {
  const value: unknown = JSON.parse(localStorage.getItem(storageKey) || '[]');
  if (!Array.isArray(value) || !value.every(valid)) throw new Error('已保存的串口节点格式无效。');
  return value;
}

export function readSerialNodes(): SerialNode[] {
  try { return storedNodes(); } catch { return []; }
}

export function subscribeSerialNodes(refresh: () => void) {
  const onStorage = (event: StorageEvent) => {
    if (event.key === null || event.key === storageKey) refresh();
  };
  window.addEventListener(changed, refresh);
  window.addEventListener('storage', onStorage);
  return () => {
    window.removeEventListener(changed, refresh);
    window.removeEventListener('storage', onStorage);
  };
}

export async function updateSerialNode(id: string, node?: SerialNode) {
  function write() {
    const nodes = storedNodes();
    const index = nodes.findIndex(item => item.id === id);
    if (index < 0 && (id || !node)) throw new Error('该串口节点已被删除，请重新选择。');
    if (!node) nodes.splice(index, 1);
    else {
      if (!valid(node)) throw new Error('请填写名称（最多 200 个字符）、串口和有效参数。');
      if (nodes.some(item => item.id !== id && item.name === node.name)) throw new Error('已有同名串口节点，请更换名称。');
      if (index < 0) nodes.push(node);
      else nodes[index] = node;
    }
    localStorage.setItem(storageKey, JSON.stringify(nodes));
    window.dispatchEvent(new Event(changed));
  }
  if (navigator.locks) await navigator.locks.request(storageKey, write);
  else write();
}
