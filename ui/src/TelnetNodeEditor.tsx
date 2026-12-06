import React from 'react';
import { NodeEditor, NodeHostFields, NodeNameField, NodePasswordFields, NodeUsernameField } from './NodeEditor';
import { useViewer } from './session-context';

import { readDirectNodes, readWebNodes, updateDirectNode, deleteWebNode, saveWebNode, type DirectNode, type DirectDraft, type WebNode } from './telnetNodes';

export type EditorMode = 'direct' | 'web';
type WebDraft = { name: string; address: string; username: string; password: string; remember: boolean; token: string };
const newDirectDraft = (): DirectDraft => ({ name: '', host: '', port: 23 });
const newWebDraft = (): WebDraft => ({ name: '', address: '', username: '', password: '', remember: true, token: '' });

type Props = {
  mode: EditorMode;
  onModeChange(mode: EditorMode): void;
  onClose(): void;
  directNodes: DirectNode[];
  webNodes: WebNode[];
  initialId: string;
  directDraft: DirectDraft;
  webDraft: WebDraft;
  onDirectSaved(node: DirectNode): void;
  onWebSaved(node: WebNode, draft: WebDraft): void;
};

export function TelnetNodeEditor(props: Props) {
  const api = useViewer();
  const { mode, onClose } = props;
  const [startWithNewNode, setStartWithNewNode] = React.useState(false);
  const initialId = startWithNewNode ? '' : props.initialId;
  const headerExtra = (id: string) => <label>连接方式<select value={mode} onChange={e => {
    setStartWithNewNode(!id);
    props.onModeChange(e.target.value as EditorMode);
  }}>
    <option value="direct">本地直连</option><option value="web">Web 端连接</option>
  </select></label>;
  if (mode === 'direct') return <NodeEditor<DirectDraft> key="direct" title="直连 Telnet 节点" initialId={initialId} initialDraft={startWithNewNode ? newDirectDraft() : props.directDraft}
    createDraft={newDirectDraft} nodes={props.directNodes.map(node => ({ id: node.id, label: node.name + ' · ' + node.host + ':' + node.port }))}
    headerExtra={headerExtra} onClose={onClose}
    load={id => {
      const node = readDirectNodes().find(item => item.id === id);
      if (!node) throw new Error('直连节点已被删除。');
      return { name: node.name, host: node.host, port: node.port };
    }}
    save={(draft, id) => {
      const host = draft.host.trim();
      if (!host || !Number.isInteger(draft.port) || draft.port < 1 || draft.port > 65535) throw new Error('请填写主机和有效端口（1–65535）。');
      const node = { id: id || crypto.randomUUID(), name: draft.name.trim() || host + ':' + draft.port, host, port: draft.port };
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
    </>}
  </NodeEditor>;
  return <NodeEditor<WebDraft> key="web" title="Web Telnet 节点" initialId={initialId} initialDraft={startWithNewNode ? newWebDraft() : props.webDraft}
    createDraft={newWebDraft} nodes={props.webNodes.map(node => ({ id: node.id, label: node.name + ' · ' + node.address }))}
    headerExtra={headerExtra} onClose={onClose}
    load={id => {
      const node = readWebNodes().find(item => item.id === id);
      if (!node) throw new Error('Web 节点已被删除。');
      return { ...newWebDraft(), name: node.name, address: node.address, username: node.username, remember: node.rememberPassword ?? true };
    }}
    save={async (draft, id) => {
      const address = draft.address.trim().split(/[?#]/)[0].replace(/\/+$/, '');
      const username = draft.username.trim();
      if (!address || !username) throw new Error('请填写服务地址和用户名。');
      const node = { id: id || crypto.randomUUID(), name: draft.name.trim() || address, address, username, rememberPassword: draft.remember };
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
      <details><summary>高级选项</summary><label>专用令牌（通常无需填写）<input type="password" autoComplete="off" value={draft.token} onChange={e => { const token = e.target.value; setDraft(old => ({ ...old, token })); }} /></label></details>
    </>}
  </NodeEditor>;
}
