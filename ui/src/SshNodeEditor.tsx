import React, { useEffect, useRef, useState } from 'react';
import { type ConfirmNodeAction, sameDraft, NodeEditor, NodeHostFields, NodeNameField, NodePasswordFields, NodeUsernameField } from './NodeEditor';
import { useViewer } from './session-context';
import type { JumpProfile, Profile } from './types';

export const emptyJump: JumpProfile = { enabled: false, host: '', port: 22, username: '', auth: 'password', keyPath: '', password: '', passphrase: '', rememberPassword: true };
export const emptySsh: Profile = { name: '', host: '', port: 22, username: '', auth: 'password', keyPath: '', password: '', passphrase: '', rememberPassword: true };

type JumpLibrary = {
  profiles: Profile[];
  jumpProfiles: JumpProfile[];
  saveJump: (draft: JumpProfile, id: string) => Promise<JumpProfile>;
  removeJump?: (id: string) => Promise<boolean>;
};

function SshFields({ value, update, jump = false }: {
  value: Profile | JumpProfile;
  update: (fields: Partial<Profile>) => void;
  jump?: boolean;
}) {
  const api = useViewer();
  const [error, setError] = useState('');
  const mounted = useRef(false);
  useEffect(() => { mounted.current = true; return () => { mounted.current = false; }; }, []);
  async function chooseKey() {
    try {
      const keyPath = await api.chooseKey();
      if (mounted.current && keyPath) update({ keyPath });
    } catch (e) { if (mounted.current) setError(String(e)); }
  }
  return <>
    <NodeNameField value={value.name || ''} required={jump} placeholder={jump ? '办公室跳板机' : '留空时使用主机地址'} onChange={name => update({ name })} />
    <NodeHostFields host={value.host} port={value.port} onHostChange={host => update({ host })} onPortChange={port => update({ port })} />
    <div className="ne-grid-2">
      <NodeUsernameField value={value.username} onChange={username => update({ username })} />
      <label>认证方式<select value={value.auth} onChange={e => update({ auth: e.target.value })}><option value="password">密码</option><option value="key">私钥</option><option value="agent">SSH Agent</option></select></label>
    </div>
    {value.auth === 'agent' && <small className="ne-hint-line">使用本机 SSH Agent 中已加载的密钥进行认证。</small>}
    {value.auth === 'password' && <div className="ne-grid-2 ne-credentials"><NodePasswordFields password={value.password || ''} remember={value.rememberPassword ?? true}
      onPasswordChange={password => update({ password })} onRememberChange={rememberPassword => update({ rememberPassword })} /></div>}
    {value.auth === 'key' && <>
      <div className="ne-picker-row"><label>私钥文件<input className="is-mono" value={value.keyPath} onChange={e => update({ keyPath: e.target.value })} /></label><button className="ne-btn" type="button" onClick={() => void chooseKey()}>选择私钥</button></div>
      <label>私钥口令<input type="password" autoComplete="off" value={value.passphrase || ''} onChange={e => update({ passphrase: e.target.value })} /></label>
      {error && <p className="settings-error" role="alert">{error}</p>}
    </>}
  </>;
}

// A server credential lookup may finish after the user switches to another draft.
function useJumpLookup() {
  const request = useRef(0);
  const select = useRef<HTMLSelectElement>(null);
  const [error, setError] = useState('');
  useEffect(() => () => { request.current++; }, []);
  function cancel() {
    request.current++;
    select.current?.setCustomValidity('');
    setError('');
  }
  async function lookup(load: () => Promise<JumpProfile>, apply: (jump: JumpProfile) => void) {
    const token = ++request.current;
    setError('');
    select.current?.setCustomValidity('正在读取认证信息，请稍候');
    try {
      const jump = await load();
      if (token === request.current) apply({ ...emptyJump, ...jump, enabled: true });
    } catch (e) {
      if (token === request.current) setError(String(e));
    } finally {
      if (token === request.current) select.current?.setCustomValidity('');
    }
  }
  return { select, error, lookup, cancel };
}

function JumpFields({ draft, setDraft, profiles, confirm }: {
  confirm: ConfirmNodeAction;
  draft: JumpProfile;
  setDraft: React.Dispatch<React.SetStateAction<JumpProfile>>;
  profiles: Profile[];
}) {
  const api = useViewer();
  const source = useJumpLookup();
  return <>
    {profiles.length > 0 && <label>从已有服务器导入（可选）<select ref={source.select} value="" onChange={e => {
      const name = e.target.value;
      if (!name) return;
      source.cancel();
      const run = () => void source.lookup(() => api.importServerAsJump(name), setDraft);
      if (draft.host || draft.username) {
        confirm({ title: '用服务器配置覆盖当前跳板机信息？', accept: '覆盖导入', cancel: '取消', run });
      } else run();
    }}>
      <option value="">选择已保存的服务器…</option>
      {profiles.map(item => <option key={item.name} value={item.name}>{item.name} · {item.username}@{item.host}:{item.port}</option>)}
    </select></label>}
    {source.error && <p className="settings-error" role="alert">{source.error}</p>}
    <SshFields jump value={draft} update={fields => { source.cancel(); setDraft(p => ({ ...p, ...fields })); }} />
  </>;
}

export function JumpNodeEditor({ initialId, initialDraft, library, onUse, onDeleted, onClose, hint, nested = false }: {
  nested?: boolean;
  initialId: string;
  initialDraft: JumpProfile;
  hint?: string;
  library: JumpLibrary;
  onUse: (jump: JumpProfile) => void | Promise<void>;
  onDeleted?: (id: string) => void;
  onClose: () => void;
}) {
  const api = useViewer();
  const { profiles, jumpProfiles, removeJump, saveJump } = library;
  return <NodeEditor<JumpProfile> title="SSH 跳板机节点" initialId={initialId} initialDraft={initialDraft}
    nested={nested} addLabel="新增跳板机" saveLabel={nested ? '保存并使用' : '保存并连接'} focusPassword={!nested}
    headerExtra={hint && <div className="ne-banner">{hint}</div>}
    nodes={jumpProfiles.flatMap(p => p.name ? [{ id: p.name, title: p.name, subtitle: `${p.host}:${p.port}` }] : [])}
    createDraft={() => ({ ...emptyJump, enabled: true })} load={async id => ({ ...emptyJump, ...await api.loadJumpProfile(id, false) })}
    save={async (draft, id) => {
      if (!nested && draft.auth === 'password' && !draft.password && !draft.hasPassword) throw new Error('请输入跳板机的登录密码。');
      await onUse(await saveJump(draft, id));
    }}
    remove={removeJump && (async id => { if (!await removeJump(id)) return false; onDeleted?.(id); return true; })} onClose={onClose}>
    {(draft, setDraft, id, confirm) => <JumpFields key={id} confirm={confirm} draft={draft} setDraft={setDraft} profiles={profiles} />}
  </NodeEditor>;
}

function targetFields(profile: Profile) {
  const { host, port, username, auth, password, hasPassword, keyPath, passphrase, rememberPassword } = profile;
  return { host, port, username, auth, password, hasPassword, keyPath, passphrase, rememberPassword };
}

export function SshTargetFields({ draft, setDraft, library, isNew }: {
  isNew: boolean;
  draft: Profile;
  setDraft: React.Dispatch<React.SetStateAction<Profile>>;
  library: JumpLibrary;
}) {
  const api = useViewer();
  const source = useJumpLookup();
  const [editingJump, setEditingJump] = useState<{ id: string; draft: JumpProfile } | null>(null);
  const jump = { ...emptyJump, ...draft.jump };
  const { profiles, jumpProfiles } = library;
  const selectedSource = draft.jumpName ? 'jump:' + draft.jumpName
    : jump.name && profiles.some(item => item.name === jump.name) ? 'server:' + jump.name : '';
  // The parent fieldset is keyed by load revision, so credentials never cross nodes.
  const cache = useRef<Partial<Record<'direct' | 'jump', ReturnType<typeof targetFields>>>>({});
  function changeMode(enabled: boolean) {
    source.cancel();
    const fields = targetFields(draft);
    cache.current[jump.enabled ? 'jump' : 'direct'] = fields;
    const previous = cache.current[enabled ? 'jump' : 'direct'];
    const blank = isNew && sameDraft(fields, targetFields(emptySsh));
    const target = previous ?? (enabled && blank ? { ...fields, host: '127.0.0.1', port: 2223, username: 'root' } : fields);
    setDraft(p => ({
      ...p, ...target,
      jump: !enabled && sameDraft(jump, { ...emptyJump, enabled: true }) ? undefined : { ...jump, enabled },
    }));
  }
  function chooseSource(value: string) {
    source.cancel();
    if (value === 'new') {
      setEditingJump({ id: '', draft: { ...emptyJump, enabled: true } });
      return;
    }
    const named = value.startsWith('jump:');
    const name = value.slice(named ? 5 : 7);
    void source.lookup(() => named ? api.loadJumpProfile(name, false) : api.importServerAsJump(name),
      loaded => setDraft(p => ({ ...p, jumpName: named ? name : undefined, jump: loaded })));
  }
  return <>
    <div className="ne-segment is-full" role="radiogroup" aria-label="连接方式">
      <label className={'ne-seg-item' + (!jump.enabled ? ' is-active' : '')}><input type="radio" name="connection-mode" checked={!jump.enabled} onChange={() => changeMode(false)} />直接连接</label>
      <label className={'ne-seg-item' + (jump.enabled ? ' is-active' : '')}><input type="radio" name="connection-mode" checked={jump.enabled} onChange={() => changeMode(true)} />通过跳板机连接</label>
    </div>
    {jump.enabled && <section className="ne-section">
      <div className="ne-picker-row">
        <label>跳板机来源<select ref={source.select} value={selectedSource} onChange={e => chooseSource(e.target.value)}>
          <option value="" disabled>{jump.host ? `当前跳板机 · ${jump.host}:${jump.port}` : '选择跳板机或服务器…'}</option>
          {jumpProfiles.length > 0 && <optgroup label="已有跳板机">{jumpProfiles.map(item => <option key={item.name} value={'jump:' + item.name}>{item.name} · {item.host}:{item.port}</option>)}</optgroup>}
          {profiles.length > 0 && <optgroup label="已保存服务器">{profiles.map(item => <option key={item.name} value={'server:' + item.name}>{item.name} · {item.host}:{item.port}</option>)}</optgroup>}
          <option value="new">新增跳板机…</option>
        </select></label>
        <button type="button" className="ne-btn" onClick={() => {
          source.cancel();
          if (jump.host) setEditingJump({ id: draft.jumpName || '', draft: jump });
          else chooseSource('new');
        }}>{jump.host ? '编辑跳板机' : '新增跳板机'}</button>
      </div>
      {source.error && <p className="ne-banner is-danger" role="alert">{source.error}</p>}
      <small className="ne-hint-line">目标需从跳板机可达。反向隧道可填 127.0.0.1 和监听端口。</small>
    </section>}
    <SshFields key={String(jump.enabled)} value={draft} update={fields => setDraft(p => ({ ...p, ...fields }))} />
    {editingJump && <JumpNodeEditor nested initialId={editingJump.id} initialDraft={editingJump.draft} library={library}
      onUse={saved => setDraft(p => ({ ...p, jumpName: saved.name, jump: { ...saved, enabled: true } }))}
      onDeleted={id => setDraft(p => p.jumpName === id ? { ...p, jumpName: undefined, jump: { ...emptyJump, enabled: true } } : p)}
      onClose={() => setEditingJump(null)} />}
  </>;
}
