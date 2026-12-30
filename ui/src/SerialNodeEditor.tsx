import React, { useEffect, useId, useState } from 'react';
import { NodeEditor, NodeNameField } from './NodeEditor';
import { readSerialNodes, serialFlowLabels, updateSerialNode } from './serialNodes';
import { useViewer } from './session-context';
import type { SerialNode } from './types';

type Props = {
  nodes: SerialNode[];
  selected?: SerialNode;
  connected: boolean;
  onClose(): void;
  onSaved(node: SerialNode): void;
};

function createDraft(): SerialNode {
  return { id: '', name: '', port: '', baud: 115200, bits: 8, parity: 'N', stop: 1, flow: 'none', end: 'CRLF' };
}

function load(id: string) {
  const node = readSerialNodes().find(item => item.id === id);
  if (!node) throw new Error('该串口节点已被删除，请重新选择。');
  return node;
}

export function SerialNodeEditor({ nodes, selected, connected, onClose, onSaved }: Props) {
  const api = useViewer();
  const baudList = useId();
  const [ports, setPorts] = useState<{ path: string; description: string }[]>([]);
  const [scan, setScan] = useState(0);
  const [scanning, setScanning] = useState(true);
  const [error, setError] = useState('');
  useEffect(() => {
    let cancelled = false;
    setScanning(true);
    setError('');
    api.serialPorts().then(result => {
      if (!cancelled) setPorts(result);
    }).catch(cause => {
      if (!cancelled) setError(String(cause));
    }).finally(() => { if (!cancelled) setScanning(false); });
    return () => { cancelled = true; };
  }, [api, scan]);

  return <NodeEditor<SerialNode> title="物理串口设置" nodes={nodes.map(n => ({ id: n.id, label: n.name + ' · ' + n.port }))}
    initialId={selected?.id || ''} initialDraft={selected || createDraft()} createDraft={createDraft} load={load} onClose={onClose}
    save={async (draft, id) => {
      const node = { ...draft, id: id || crypto.randomUUID(), name: draft.name.trim() };
      await updateSerialNode(id, node);
      onSaved(node);
    }}
    remove={async id => {
      if (!await api.confirmSerialNodeDelete(load(id).name)) return false;
      await updateSerialNode(id);
    }}>
    {(draft, change) => <>
      <NodeNameField required value={draft.name} onChange={name => change({ ...draft, name })} placeholder="例如：调试板" />
      <div className="node-editor-picker">
        <label>串口<select aria-label="串口" required value={draft.port} onChange={e => change({ ...draft, port: e.target.value })}>
          <option disabled value="">{scanning ? '正在查找串口…' : '请选择串口'}</option>
          {draft.port && !ports.some(p => p.path === draft.port) &&
            <option value={draft.port}>{draft.port}{!scanning && !error && '（未检测到）'}</option>}
          {ports.map(port => <option key={port.path} value={port.path}>{port.path}{port.description && ' · ' + port.description}</option>)}
        </select></label>
        <button type="button" disabled={scanning} onClick={() => setScan(value => value + 1)}>{scanning ? '查找中…' : '刷新'}</button>
      </div>
      {error ? <small role="alert">{error}</small> : !scanning && !ports.length && <small role="status">未检测到串口，请接入设备后点击刷新。</small>}
      <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 12 }}>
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
      {connected && <small>修改的参数将在下次连接时生效。</small>}
      <small>默认收到可打印输出后自动保存到下载目录的 serial 文件夹，清屏不影响日志。</small>
    </>}
  </NodeEditor>;
}
