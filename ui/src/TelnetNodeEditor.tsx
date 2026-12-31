import React from 'react';
import { KeepaliveFields, sameDraft, type RailState, NodeEditor, NodeHostFields, NodeNameField, NodePasswordFields, NodeUsernameField } from './NodeEditor';
import { useViewer } from './session-context';
import type { Profile } from './types';

import { readDirectNodes, readWebNodes, updateDirectNode, deleteWebNode, saveWebNode, isPresetWebNode, type DirectNode, type DirectDraft, type WebNode } from './telnetNodes';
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
  const title = device ? '按设备号同时连接 SSH' : '连接 Telnet 时同时连接 SSH';
  const missing = !!value && !profiles.some(p => p.name === value);
  return <section className="ne-section">
    <div className="ne-section-head">
      <div>
        <h3 className="ne-section-title">{title}</h3>
        <p className="ne-section-sub">{device
          ? device.number.trim() ? `仅对当前设备生效，已关联 ${device.options.length} 台设备。` : '先填写或选择设备号，再开启该设备的 SSH 文件关联。'
          : '在左侧显示远程文件，终端继续使用 Telnet。'}</p>
      </div>
      <label className="ne-switch">
        <input type="checkbox" aria-label={title} disabled={!!device && !device.number.trim()} checked={enabled}
          onChange={e => change(e.target.checked ? '' : undefined)} /><span />
      </label>
    </div>
    {(device || enabled) && <div className={device && enabled ? 'ne-grid-2' : undefined}>
      {device && <label>关联设备号
        <input value={device.number} list={list} placeholder="选择已关联设备或填写设备号" onChange={e => device.select(e.target.value)} />
        <datalist id={list}>{device.options.map(number => <option key={number} value={number}>{number}</option>)}</datalist>
      </label>}
      {enabled && <label>关联 SSH 配置<select value={value} onChange={e => change(e.target.value)}>
        <option value="">请选择已保存的 SSH 配置</option>
        {missing && <option value={value} disabled>{value}（已失效）</option>}
        {profiles.map(p => <option key={p.name} value={p.name}>{p.name} · {p.username}@{p.host}:{p.port}{p.jump?.enabled ? ' · 经 ' + (p.jumpName || p.jump.host) : ''}</option>)}
      </select></label>}
    </div>}
    {enabled && !profiles.length && <small>请先在 SSH 连接区的「设置」中保存一个 SSH 节点。</small>}
    {missing && <small className="ne-banner">关联的 SSH 配置已失效，请重新选择或关闭关联。</small>}
  </section>;
}

function directDraft({ id, ...node }: DirectNode) {
  return withDirectKeepalive(node);
}

function webDraft(node: WebNode): WebDraft {
  return { ...newWebDraft(), name: node.name, address: node.address, username: node.username,
    remember: node.rememberPassword ?? true, sshByDevice: node.sshByDevice };
}

function webValues({ device, sshByDevice, ...fields }: WebDraft) {
  return { ...fields, sshByDevice: sshByDevice ?? {} };
}

function serviceAddress(address: string) {
  return address.trim().split(/[?#]/)[0].replace(/\/+$/, '');
}

export function TelnetNodeEditor(props: Props) {
  const api = useViewer();
  const { mode, onClose } = props;
  function validateLink(name?: string) {
    if (name !== undefined && !props.profiles.some(p => p.name === name)) throw new Error('请选择有效的 SSH 配置，或关闭同时连接。');
  }
  const [rails, setRails] = React.useState<Partial<Record<EditorMode, RailState>>>({});
  const rail = rails[mode];
  const library = mode === 'direct' ? props.directNodes : props.webNodes;
  const initialId = rail ? library.find(n => n.id === rail.id)?.id ?? '' : props.initialId;
  const topBar = (navigate: (action: (state: RailState) => void) => void) =>
    <div className="ne-segment" role="group" aria-label="连接方式">
      {(['direct', 'web'] as const).map(next => {
        const direct = next === 'direct';
        const nodes = direct ? props.directNodes : props.webNodes;
        return <button key={next} type="button" aria-pressed={mode === next}
          className={'ne-seg-item' + (mode === next ? ' is-active' : '')}
          onClick={() => {
            if (next === mode) return;
            navigate(current => {
              const previous = rails[next];
              const id = current.id ? previous?.id ?? nodes[0]?.id ?? '' : '';
              setRails({ [mode]: current, [next]: { id, query: previous?.query ?? '', scroll: previous?.scroll ?? 0 } });
              props.onModeChange(next);
            });
          }}>
          {direct ? '本地直连' : 'Web 端连接'} <span className="ne-seg-count">{nodes.length}</span>
        </button>;
      })}
    </div>;
  const shared = { title: 'Telnet 节点', libraryKey: mode, rail, initialId, topBar, onClose };
  const direct = props.directNodes.find(node => node.id === initialId);
  if (mode === 'direct') return <NodeEditor<DirectDraft> {...shared} addLabel="新增直连节点"
    initialDraft={!rail ? withDirectKeepalive(props.directDraft) : direct ? directDraft(direct) : newDirectDraft()}
    createDraft={newDirectDraft} nodes={props.directNodes.map(node => ({ id: node.id, title: node.name, subtitle: node.host + ':' + node.port }))}
    load={id => {
      const node = readDirectNodes().find(item => item.id === id);
      if (!node) throw new Error('直连节点已被删除。');
      return directDraft(node);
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
      <KeepaliveFields interval={draft.keepaliveInterval} text={draft.keepaliveText}
        change={fields => setDraft(old => ({ ...old, ...fields }))} />
    </>}
  </NodeEditor>;
  const web = props.webNodes.find(node => node.id === initialId);
  return <NodeEditor<WebDraft> {...shared} addLabel="新增 Web 节点"
    focusUsername={Boolean(web?.preset && !web.username)}
    initialDraft={!rail ? props.webDraft : web ? webDraft(web) : newWebDraft()}
    isDirty={(draft, initial) => !sameDraft(webValues(draft), webValues(initial))}
    createDraft={newWebDraft}
    nodes={props.webNodes.map(node => ({
      id: node.id,
      title: node.name,
      subtitle: node.address.replace(/^https?:\/\//, ''),
      tag: node.preset ? '内置' : undefined,
      tooltip: `${node.name} · ${node.address}${node.preset && !node.username ? '（内置，未填写账号）' : ''}`,
    }))}
    canRemove={id => !isPresetWebNode(id)}
    load={id => {
      const node = readWebNodes().find(item => item.id === id);
      if (!node) throw new Error('Web 节点已被删除。');
      return webDraft(node);
    }}
    save={async (draft, id) => {
      const address = serviceAddress(draft.address);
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
    {(draft, setDraft, id) => {
      const previous = props.webNodes.find(node => node.id === id);
      const isUnconfiguredPreset = Boolean(id && isPresetWebNode(id) && !previous?.username);
      const addressChanged = previous && previous.address !== serviceAddress(draft.address)
        && !!Object.keys(previous.sshByDevice ?? {}).length && !!Object.keys(draft.sshByDevice ?? {}).length;
      return <>
        {isUnconfiguredPreset && <div className="ne-banner is-info" role="status">内置 Web 节点未预设账号和密码，请填写你的用户名和密码后保存。</div>}
        <NodeNameField value={draft.name} onChange={name => setDraft(old => ({ ...old, name }))} placeholder="选填，默认使用服务地址" />
        <label>服务地址<input className="is-mono" required aria-label="Web 服务地址" value={draft.address} placeholder="http://服务器:端口" onChange={e => { const address = e.target.value; setDraft(old => ({ ...old, address })); }} /></label>
        {addressChanged && <div className="ne-banner" role="status">更换服务地址前，请先取消原设备的 SSH 关联，或新增 Web 节点。</div>}
        <div className="ne-grid-2">
          <NodeUsernameField value={draft.username} onChange={username => setDraft(old => ({ ...old, username }))} />
          <NodePasswordFields password={draft.password} remember={draft.remember} onPasswordChange={password => setDraft(old => ({ ...old, password }))} onRememberChange={remember => setDraft(old => ({ ...old, remember }))} />
        </div>
        <SshLink profiles={props.profiles}
          device={{ number: draft.device, options: Object.keys(draft.sshByDevice || {}).filter(Boolean), select: device => setDraft(old => ({ ...old, device })) }}
          value={Object.hasOwn(draft.sshByDevice || {}, draft.device.trim()) ? draft.sshByDevice?.[draft.device.trim()] : undefined}
          change={name => setDraft(old => {
            const links = { ...old.sshByDevice };
            if (name === undefined) delete links[old.device.trim()];
            else links[old.device.trim()] = name;
            return { ...old, sshByDevice: links };
          })} />
        <details className="ne-details"><summary>高级选项（专用令牌）</summary><label>专用令牌（通常无需填写）<input type="password" autoComplete="off" value={draft.token} onChange={e => { const token = e.target.value; setDraft(old => ({ ...old, token })); }} /></label></details>
      </>;
    }}
  </NodeEditor>;
}
