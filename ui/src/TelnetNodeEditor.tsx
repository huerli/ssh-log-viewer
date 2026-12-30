import React from 'react';
import { NodeEditor, NodeHostFields, NodeNameField, NodePasswordFields, NodeUsernameField } from './NodeEditor';
import { useViewer } from './session-context';
import type { Profile } from './types';

import { readDirectNodes, readWebNodes, updateDirectNode, deleteWebNode, saveWebNode, type DirectNode, type DirectDraft, type WebNode } from './telnetNodes';
import {
  DEFAULT_KEEPALIVE_INTERVAL,
  MAX_KEEPALIVE_INTERVAL,
  MIN_KEEPALIVE_INTERVAL,
  isValidKeepaliveInterval,
  isValidKeepaliveText,
  normalizeKeepalive,
} from './serialNodes';

export type EditorMode = 'direct' | 'web';
type WebDraft = { name: string; address: string; username: string; password: string; remember: boolean; token: string; device: string; sshByDevice?: Record<string, string> };
const newDirectDraft = (): DirectDraft => ({
  name: '',
  host: '',
  port: 23,
  keepaliveInterval: DEFAULT_KEEPALIVE_INTERVAL,
  keepaliveText: '',
});
const withDirectKeepalive = (draft: DirectDraft): DirectDraft => {
  const { interval, text } = normalizeKeepalive(draft);
  return { ...draft, keepaliveInterval: interval, keepaliveText: text };
};
const newWebDraft = (): WebDraft => ({ name: '', address: '', username: '', password: '', remember: true, token: '', device: '' });

type Props = {
  mode: EditorMode;
  onModeChange(mode: EditorMode): void;
  onClose(): void;
  directNodes: DirectNode[];
  profiles: Profile[];
  webNodes: WebNode[];
  initialId: string;
  directDraft: DirectDraft;
  webDraft: WebDraft;
  onDirectSaved(node: DirectNode): void;
  onWebSaved(node: WebNode, draft: WebDraft): void;
};

function SshLink({ profiles, value, change, device }: {
  profiles: Profile[]; value?: string; change(value?: string): void;
  device?: { number: string; options: string[]; select(number: string): void };
}) {
  const list = React.useId();
  const enabled = value !== undefined;
  return <div className="telnet-ssh-link">
    {device && <label>关联设备号
      <input value={device.number} list={list} placeholder="选择已关联设备或填写设备号" onChange={e => device.select(e.target.value)} />
      <datalist id={list}>{device.options.map(number => <option key={number} value={number} />)}</datalist>
    </label>}
    <label><input type="checkbox" disabled={!!device && !device.number.trim()} checked={enabled} onChange={e => change(e.target.checked ? '' : undefined)} />连接 Telnet 时同时连接 SSH</label>
    <small>{device ? device.number.trim() ? '仅对所填设备号生效。' : '先填写或选择设备号，再开启关联。' : ''}在左侧显示远程文件，终端继续使用 Telnet。</small>
    <label>关联 SSH 配置<select disabled={!enabled} value={value || ''} onChange={e => change(e.target.value)}>
      <option value="">请选择已保存的 SSH 配置</option>
      {value && !profiles.some(p => p.name === value) && <option value={value} disabled>{value}（已失效）</option>}
      {profiles.map(p => <option key={p.name} value={p.name}>{p.name} · {p.username}@{p.host}:{p.port}{p.jump?.enabled ? ' · 经 ' + (p.jumpName || p.jump.host) : ''}</option>)}
    </select></label>
    {enabled && !profiles.length && <small>请先在 SSH 连接区的「设置」中保存一个 SSH 节点。</small>}
  </div>;
}

export function TelnetNodeEditor(props: Props) {
  const api = useViewer();
  const { mode, onClose } = props;
  function validateLink(name?: string) {
    if (name !== undefined && !props.profiles.some(p => p.name === name)) throw new Error('请选择有效的 SSH 配置，或关闭同时连接。');
  }
  const [startWithNewNode, setStartWithNewNode] = React.useState(false);
  const initialId = startWithNewNode ? '' : props.initialId;
  const headerExtra = (id: string) => <label>连接方式<select value={mode} onChange={e => {
    setStartWithNewNode(!id);
    props.onModeChange(e.target.value as EditorMode);
  }}>
    <option value="direct">本地直连</option><option value="web">Web 端连接</option>
  </select></label>;
  if (mode === 'direct') return <NodeEditor<DirectDraft> key="direct" title="直连 Telnet 节点" initialId={initialId} initialDraft={startWithNewNode ? newDirectDraft() : withDirectKeepalive(props.directDraft)}
    createDraft={newDirectDraft} nodes={props.directNodes.map(node => ({ id: node.id, label: node.name + ' · ' + node.host + ':' + node.port }))}
    headerExtra={headerExtra} onClose={onClose}
    load={id => {
      const node = readDirectNodes().find(item => item.id === id);
      if (!node) throw new Error('直连节点已被删除。');
      return withDirectKeepalive({
        name: node.name,
        host: node.host,
        port: node.port,
        sshProfile: node.sshProfile,
        keepaliveInterval: node.keepaliveInterval,
        keepaliveText: node.keepaliveText,
      });
    }}
    save={(draft, id) => {
      const host = draft.host.trim();
      if (!host || !Number.isInteger(draft.port) || draft.port < 1 || draft.port > 65535) throw new Error('请填写主机和有效端口（1–65535）。');
      const interval = draft.keepaliveInterval ?? DEFAULT_KEEPALIVE_INTERVAL;
      const text = draft.keepaliveText ?? '';
      if (!isValidKeepaliveInterval(interval)) {
        throw new Error(`空闲保活间隔需为 ${MIN_KEEPALIVE_INTERVAL} 至 ${MAX_KEEPALIVE_INTERVAL} 的整数秒。`);
      }
      if (!isValidKeepaliveText(text)) {
        throw new Error('空闲保活发送内容需为单行文本且不超过 2048 个字符。');
      }
      validateLink(draft.sshProfile);
      const node = {
        id: id || crypto.randomUUID(),
        name: draft.name.trim() || host + ':' + draft.port,
        host,
        port: draft.port,
        sshProfile: draft.sshProfile,
        keepaliveInterval: interval,
        keepaliveText: text,
      };
      updateDirectNode(id, node);
      props.onDirectSaved(node);
    }}
    remove={async id => {
      const node = readDirectNodes().find(item => item.id === id);
      if (!node) throw new Error('直连节点已被删除。');
      if (!await api.confirmTelnetNodeDelete(node.name)) return false;
      updateDirectNode(id);
    }}>
    {(draft, setDraft) => <>
      <NodeNameField value={draft.name} onChange={name => setDraft(old => ({ ...old, name }))} placeholder="选填，默认使用主机和端口" />
      <NodeHostFields host={draft.host} port={draft.port} onHostChange={host => setDraft(old => ({ ...old, host }))} onPortChange={port => setDraft(old => ({ ...old, port }))} />
      <SshLink profiles={props.profiles} value={draft.sshProfile} change={sshProfile => setDraft(old => ({ ...old, sshProfile }))} />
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
            onChange={e => setDraft(old => ({ ...old, keepaliveInterval: e.target.value === '' ? undefined : Number(e.target.value) }))}
          /></label>
          <label>发送内容<input
            type="text"
            aria-label="空闲保活发送内容"
            maxLength={2048}
            placeholder="留空仅发回车"
            value={draft.keepaliveText ?? ''}
            onChange={e => setDraft(old => ({ ...old, keepaliveText: e.target.value.replace(/[\r\n]/g, '') }))}
          /></label>
        </div>
        <small>连接后在侧栏勾选「空闲保活」生效；留空仅发送回车，手动输入自动重置计时。</small>
      </div>
    </>}
  </NodeEditor>;
  return <NodeEditor<WebDraft> key="web" title="Web Telnet 节点" initialId={initialId} initialDraft={startWithNewNode ? newWebDraft() : props.webDraft}
    createDraft={newWebDraft} nodes={props.webNodes.map(node => ({ id: node.id, label: node.name + ' · ' + node.address }))}
    headerExtra={headerExtra} onClose={onClose}
    load={id => {
      const node = readWebNodes().find(item => item.id === id);
      if (!node) throw new Error('Web 节点已被删除。');
      return { ...newWebDraft(), name: node.name, address: node.address, username: node.username, remember: node.rememberPassword ?? true, sshByDevice: node.sshByDevice };
    }}
    save={async (draft, id) => {
      const address = draft.address.trim().split(/[?#]/)[0].replace(/\/+$/, '');
      const username = draft.username.trim();
      if (!address || !username) throw new Error('请填写服务地址和用户名。');
      const links = Object.entries(draft.sshByDevice || {});
      const previous = props.webNodes.find(node => node.id === id);
      if (previous && previous.address !== address && Object.keys(previous.sshByDevice || {}).length && links.length) {
        throw new Error('更换服务地址前，请先取消原设备的 SSH 关联，或新增 Web 节点。');
      }
      for (const [number, name] of links) {
        if (!number) throw new Error('请填写关联设备号。');
        validateLink(name);
      }
      const node = { id: id || crypto.randomUUID(), name: draft.name.trim() || address, address, username, rememberPassword: draft.remember, sshByDevice: links.length ? Object.fromEntries(links) : undefined };
      await saveWebNode(id, node, () => api.webTelnetPassword(address, username, draft.password, draft.remember));
      props.onWebSaved(node, draft);
    }}
    remove={async id => {
      const node = readWebNodes().find(item => item.id === id);
      if (!node) throw new Error('Web 节点已被删除。');
      if (!await api.confirmTelnetNodeDelete(node.name)) return false;
      await deleteWebNode(id);
    }}>
    {(draft, setDraft) => <>
      <NodeNameField value={draft.name} onChange={name => setDraft(old => ({ ...old, name }))} placeholder="选填，默认使用服务地址" />
      <label>服务地址<input required aria-label="Web 服务地址" value={draft.address} placeholder="http://服务器:端口" onChange={e => { const address = e.target.value; setDraft(old => ({ ...old, address })); }} /></label>
      <NodeUsernameField value={draft.username} onChange={username => setDraft(old => ({ ...old, username }))} />
      <NodePasswordFields password={draft.password} remember={draft.remember} onPasswordChange={password => setDraft(old => ({ ...old, password }))} onRememberChange={remember => setDraft(old => ({ ...old, remember }))} />
      <SshLink profiles={props.profiles}
        device={{ number: draft.device, options: Object.keys(draft.sshByDevice || {}).filter(Boolean), select: device => setDraft(old => ({ ...old, device })) }}
        value={Object.hasOwn(draft.sshByDevice || {}, draft.device.trim()) ? draft.sshByDevice?.[draft.device.trim()] : undefined}
        change={name => setDraft(old => {
          const links = { ...old.sshByDevice };
          if (name === undefined) delete links[old.device.trim()];
          else links[old.device.trim()] = name;
          return { ...old, sshByDevice: links };
        })} />
      <details><summary>高级选项</summary><label>专用令牌（通常无需填写）<input type="password" autoComplete="off" value={draft.token} onChange={e => { const token = e.target.value; setDraft(old => ({ ...old, token })); }} /></label></details>
    </>}
  </NodeEditor>;
}
