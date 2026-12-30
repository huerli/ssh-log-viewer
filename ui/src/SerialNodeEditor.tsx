import React, { useId, useMemo } from 'react';
import { NodeEditor, NodeNameField } from './NodeEditor';
import {
  DEFAULT_KEEPALIVE_INTERVAL,
  MAX_KEEPALIVE_INTERVAL,
  MIN_KEEPALIVE_INTERVAL,
  isValidKeepaliveInterval,
  isValidKeepaliveText,
  normalizeKeepalive,
  readSerialNodes,
  serialFlowLabels,
  updateSerialNode,
} from './serialNodes';
import { SerialPortPicker, type SerialPickerGroup } from './SerialPortPicker';
import type { DetectedSerialPort } from './serialPorts';
import { useViewer } from './session-context';
import type { SerialNode } from './types';

type Props = {
  nodes: SerialNode[];
  selected?: SerialNode;
  initialPort?: string;
  connected: boolean;
  ports: DetectedSerialPort[];
  scanned: boolean;
  scanning: boolean;
  scanError: string;
  onRefresh(): Promise<void>;
  onClose(): void;
  onSaved(node: SerialNode): void;
};

function createDraft(port = ''): SerialNode {
  return {
    id: '',
    name: '',
    port,
    baud: 115200,
    bits: 8,
    parity: 'N',
    stop: 1,
    flow: 'none',
    end: 'CRLF',
    keepaliveInterval: DEFAULT_KEEPALIVE_INTERVAL,
    keepaliveText: '',
  };
}

function withKeepaliveDefaults(node: SerialNode): SerialNode {
  const { interval, text } = normalizeKeepalive(node);
  return { ...node, keepaliveInterval: interval, keepaliveText: text };
}

function load(id: string) {
  const node = readSerialNodes().find(item => item.id === id);
  if (!node) throw new Error('该串口节点已被删除，请重新选择。');
  return withKeepaliveDefaults(node);
}

export function SerialNodeEditor({
  nodes,
  selected,
  initialPort = '',
  connected,
  ports,
  scanned,
  scanning,
  scanError,
  onRefresh,
  onClose,
  onSaved,
}: Props) {
  const api = useViewer();
  const baudList = useId();
  const onlinePaths = useMemo(() => new Set(ports.map(port => port.path)), [ports]);

  return <NodeEditor<SerialNode>
    title="物理串口设置"
    nodes={nodes.map(n => ({ id: n.id, label: n.name + ' · ' + n.port }))}
    initialId={selected?.id || ''}
    initialDraft={selected ? withKeepaliveDefaults(selected) : createDraft(initialPort)}
    createDraft={() => createDraft()}
    load={load}
    onClose={onClose}
    save={async (draft, id) => {
      if (!draft.port.trim()) throw new Error('请选择串口。');
      const interval = draft.keepaliveInterval ?? DEFAULT_KEEPALIVE_INTERVAL;
      const text = draft.keepaliveText ?? '';
      if (!isValidKeepaliveInterval(interval)) {
        throw new Error(`空闲保活间隔需为 ${MIN_KEEPALIVE_INTERVAL} 至 ${MAX_KEEPALIVE_INTERVAL} 的整数秒。`);
      }
      if (!isValidKeepaliveText(text)) {
        throw new Error('空闲保活发送内容需为单行文本且不超过 2048 个字符。');
      }
      const node: SerialNode = {
        ...draft,
        id: id || crypto.randomUUID(),
        name: draft.name.trim(),
        keepaliveInterval: interval,
        keepaliveText: text,
      };
      await updateSerialNode(id, node);
      onSaved(node);
    }}
    remove={async id => {
      if (!await api.confirmSerialNodeDelete(load(id).name)) return false;
      await updateSerialNode(id);
    }}
  >
    {(draft, change) => {
      const draftMissing = Boolean(draft.port && scanned && !onlinePaths.has(draft.port));
      const matchedPort = ports.find(port => port.path === draft.port);
      const groups: SerialPickerGroup[] = [
        {
          label: '已检测到的串口',
          options: ports.map(port => ({
            value: port.path,
            label: port.path,
            detail: port.description || undefined,
            online: true,
          })),
        },
        ...(draftMissing ? [{
          label: '当前草稿端口',
          options: [{
            value: draft.port,
            label: draft.port,
            online: false,
            tag: '未检测到',
          }],
        }] : []),
      ];
      return <>
        <NodeNameField required value={draft.name} onChange={name => change({ ...draft, name })} placeholder="例如：调试板" />
        <div className="serial-editor-port-field">
          <div className="serial-editor-port-head">
            <span>串口</span>
            <small>{scanning ? '正在查找…' : scanned ? `发现 ${ports.length} 个串口` : ''}</small>
          </div>
          <div className="node-editor-picker">
            <SerialPortPicker
              ariaLabel="串口"
              placeholder={scanning ? '正在查找串口…' : '请选择串口'}
              value={draft.port}
              triggerLabel={draft.port
                ? `${draft.port}${matchedPort?.description ? ' · ' + matchedPort.description : draftMissing ? '（未检测到）' : ''}`
                : undefined}
              triggerOnline={draft.port ? !draftMissing && onlinePaths.has(draft.port) : undefined}
              groups={groups}
              emptyText="未检测到串口，接入设备后将自动显示。"
              onChange={port => change({ ...draft, port })}
            />
            <button type="button" disabled={scanning} onClick={() => void onRefresh()}>{scanning ? '查找中…' : '刷新'}</button>
          </div>
        </div>
        {scanError ? <small role="alert">{scanError}</small> : draftMissing ? (
          <div className="serial-editor-port-warn" role="status">
            串口 {draft.port} 当前未检测到，已保留编辑草稿，不会自动替换。
          </div>
        ) : scanned && !ports.length && <small role="status">未检测到串口，接入设备后自动更新或点击刷新。</small>}
        <div className="serial-parameters">
          <label>波特率<input type="number" required min={1} max={4000000} list={baudList} value={draft.baud || ''}
            onChange={e => change({ ...draft, baud: Number(e.target.value) })} /></label>
          <datalist id={baudList}>{[1200, 2400, 4800, 9600, 19200, 38400, 57600, 115200, 230400, 460800, 921600].map(rate => <option key={rate} value={rate} />)}</datalist>
          <label>数据位<select aria-label="数据位" value={draft.bits} onChange={e => change({ ...draft, bits: Number(e.target.value) as SerialNode['bits'] })}>
            {[8, 7, 6, 5].map(bits => <option key={bits} value={bits}>{bits}</option>)}
          </select></label>
          <label>校验位<select aria-label="校验位" value={draft.parity} onChange={e => change({ ...draft, parity: e.target.value as SerialNode['parity'] })}>
            <option value="N">无（N）</option><option value="E">偶校验（E）</option><option value="O">奇校验（O）</option>
          </select></label>
          <label>停止位<select aria-label="停止位" value={draft.stop} onChange={e => change({ ...draft, stop: Number(e.target.value) as SerialNode['stop'] })}>
            <option value="1">1</option><option value="2">2</option>
          </select></label>
          <label>流控<select aria-label="流控" value={draft.flow} onChange={e => change({ ...draft, flow: e.target.value as SerialNode['flow'] })}>
            {Object.entries(serialFlowLabels).map(([value, label]) => <option key={value} value={value}>{label}</option>)}
          </select></label>
          <label>换行符<select aria-label="换行符" value={draft.end} onChange={e => change({ ...draft, end: e.target.value as SerialNode['end'] })}>
            <option>CRLF</option><option>CR</option><option>LF</option><option value="NONE">无</option>
          </select></label>
        </div>
        <div className="node-editor-keepalive">
          <strong>空闲保活</strong>
          <div className="node-editor-keepalive-fields">
            <label>空闲间隔（秒）<input
              type="number"
              aria-label="空闲保活间隔（秒）"
              required
              min={MIN_KEEPALIVE_INTERVAL}
              max={MAX_KEEPALIVE_INTERVAL}
              step={1}
              value={draft.keepaliveInterval ?? ''}
              onChange={e => change({ ...draft, keepaliveInterval: e.target.value === '' ? undefined : Number(e.target.value) })}
            /></label>
            <label>发送内容<input
              type="text"
              aria-label="空闲保活发送内容"
              maxLength={2048}
              placeholder="留空仅发回车"
              value={draft.keepaliveText ?? ''}
              onChange={e => change({ ...draft, keepaliveText: e.target.value.replace(/[\r\n]/g, '') })}
            /></label>
          </div>
          <small>连接后在侧栏勾选「空闲保活」生效；留空仅发送回车，手动输入自动重置计时。</small>
        </div>
        {connected && <small>修改串口硬件参数将在下次连接时生效；空闲保活参数保存后立即更新。</small>}
        <small>默认收到可打印输出后自动保存到下载目录的 serial 文件夹，清屏不影响日志。</small>
      </>;
    }}
  </NodeEditor>;
}
