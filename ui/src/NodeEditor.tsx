import React, { useLayoutEffect, useRef, useState, type Dispatch, type ReactNode, type SetStateAction } from 'react';
import { createPortal } from 'react-dom';
import { MIN_KEEPALIVE_INTERVAL, MAX_KEEPALIVE_INTERVAL } from './serialNodes';
import './NodeEditor.css';

type NodeItem = { id: string; title: string; subtitle?: string; online?: boolean; tag?: string; tooltip?: string };
export type RailState = { id: string; query: string; scroll: number };
type Confirmation = { title: string; accept: string; cancel: string; run(): void };
export type ConfirmNodeAction = (request: Confirmation) => void;

export function sameDraft(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) return true;
  if (!a || !b || typeof a !== 'object' || typeof b !== 'object') return false;
  return [...new Set([...Object.keys(a), ...Object.keys(b)])].every(key =>
    sameDraft(Reflect.get(a, key), Reflect.get(b, key)));
}

function describe(item: NodeItem) {
  return item.tooltip || [item.title, item.subtitle].filter(Boolean).join(' · ');
}

type NodeEditorProps<T> = {
  title: string;
  nodes: NodeItem[];
  nested?: boolean;
  saveLabel?: string;
  addLabel?: string;
  focusPassword?: boolean;
  focusUsername?: boolean;
  libraryKey?: string;
  rail?: RailState;
  topBar?(navigate: (action: (state: RailState) => void) => void): ReactNode;
  isDirty?(draft: T, initial: T): boolean;
  initialId: string;
  initialDraft: T;
  createDraft(): T;
  load(id: string): T | Promise<T>;
  save(draft: T, id: string): void | Promise<void>;
  remove?(id: string): boolean | void | Promise<boolean | void>;
  canRemove?(id: string): boolean;
  onClose(): void;
  headerExtra?: ReactNode | ((id: string) => ReactNode);
  children(draft: T, setDraft: Dispatch<SetStateAction<T>>, id: string, confirm: ConfirmNodeAction): ReactNode;
};

export function NodeEditor<T>(props: NodeEditorProps<T>) {
  const dialog = useRef<HTMLDialogElement>(null);
  const cancel = useRef<() => void>(() => {});
  useLayoutEffect(() => {
    const element = dialog.current!;
    element.showModal();
    // The list has no layout until the native dialog is in the top layer.
    element.querySelector('.ne-node-item.is-selected')?.scrollIntoView({ block: 'nearest' });
    if (props.focusPassword) {
      element.querySelector<HTMLInputElement>('input[type=password]')?.focus();
    } else if (props.focusUsername) {
      element.querySelector<HTMLInputElement>('[data-node-username]')?.focus();
    } else if (!props.initialId) {
      element.querySelector<HTMLInputElement>('[data-node-name]')?.focus();
    } else {
      element.querySelector<HTMLElement>('.ne-node-item.is-selected, .ne-seg-item.is-active, [data-node-name]')?.focus();
    }
    return () => element.close();
  }, []);

  return createPortal(<dialog ref={dialog} aria-label={props.title}
    className={'node-editor' + (props.nested ? ' is-nested' : '')}
    onCancel={event => { event.preventDefault(); event.stopPropagation(); cancel.current(); }}>
    <EditorForm key={props.libraryKey} {...props} cancelRef={cancel} />
  </dialog>, document.body);
}

// Only the form changes library. The native modal stays in the top layer.
function EditorForm<T>({ title, nodes, initialId, initialDraft, createDraft, load, save, remove, canRemove, onClose,
  headerExtra, children, topBar, rail, saveLabel = '保存', addLabel = '新增节点', isDirty, cancelRef
}: NodeEditorProps<T> & { cancelRef: React.RefObject<() => void> }) {
  const form = useRef<HTMLFormElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const body = useRef<HTMLDivElement>(null);
  const [query, setQuery] = useState(rail?.query ?? '');
  const [snapshot, setSnapshot] = useState(initialDraft);
  const [confirmation, setConfirmation] = useState<Confirmation | null>(null);
  const confirmCancel = useRef<HTMLButtonElement>(null);
  const previousFocus = useRef<HTMLElement | null>(null);
  const [id, setId] = useState(initialId);
  const [draft, setDraft] = useState(initialDraft);
  const [draftKey, setDraftKey] = useState(0);
  const [pending, setPending] = useState<'load' | 'save' | 'delete' | null>(null);
  const [error, setError] = useState('');
  const revision = useRef(0);
  const writing = useRef(false);

  const dirty = isDirty ? isDirty(draft, snapshot) : !sameDraft(draft, snapshot);
  const currentNode = nodes.find(node => node.id === id);
  const filter = nodes.length > 6 ? query.trim().toLowerCase() : '';
  const visible = filter ? nodes.filter(node => describe(node).toLowerCase().includes(filter)) : nodes;
  const confirm: ConfirmNodeAction = request => {
    previousFocus.current = document.activeElement as HTMLElement;
    setConfirmation(request);
  };
  function guard(run: () => void) {
    if (writing.current || confirmation) return;
    if (dirty) confirm({ title: '放弃未保存的修改？', accept: '放弃更改', cancel: '继续编辑', run });
    else run();
  }
  useLayoutEffect(() => {
    cancelRef.current = () => confirmation ? setConfirmation(null) : guard(onClose);
  });
  useLayoutEffect(() => {
    if (confirmation) confirmCancel.current?.focus();
    else {
      previousFocus.current?.focus();
      previousFocus.current = null;
    }
  }, [confirmation]);
  useLayoutEffect(() => {
    if (rail) list.current!.scrollTop = rail.scroll;
    if (rail && initialId) form.current?.querySelector<HTMLButtonElement>('.ne-seg-item.is-active')?.focus();
    return () => { revision.current++; };
  }, []);
  useLayoutEffect(() => {
    body.current!.scrollTop = 0;
    if (!id && (draftKey || rail)) form.current?.querySelector<HTMLInputElement>('[data-node-name]')?.focus();
  }, [draftKey]);

  async function select(next: string) {
    if (writing.current) return;
    const current = ++revision.current;
    setError('');
    if (!next) {
      setId('');
      const blank = createDraft();
      setSnapshot(blank);
      setDraft(blank);
      setDraftKey(current);
      setPending(null);
      return;
    }
    setPending('load');
    try {
      const loaded = await load(next);
      if (revision.current === current) {
        setId(next);
        setDraft(loaded);
        setSnapshot(loaded);
        setDraftKey(current);
      }
    } catch (cause) {
      if (revision.current === current) setError(String(cause));
    } finally {
      if (revision.current === current) setPending(null);
    }
  }

  async function submit(action: 'save' | 'delete') {
    if (pending || writing.current) return;
    writing.current = true;
    setError('');
    setPending(action);
    try {
      if (action === 'delete') {
        if (!id || !remove || await remove(id) === false) return;
      } else {
        await save(draft, id);
      }
      onClose();
    } catch (cause) {
      setError(String(cause));
    } finally {
      writing.current = false;
      setPending(null);
    }
  }

  function choose(next: string) {
    if (!next || next !== id || pending === 'load') guard(() => void select(next));
  }
  const close = <button type="button" className="ne-close" aria-label="关闭节点编辑器" disabled={writing.current}
    onClick={() => guard(onClose)}><svg viewBox="0 0 16 16" aria-hidden="true"><path d="M3 3l10 10M13 3L3 13" /></svg></button>;
  const newNode = <button type="button" className={'ne-add-btn' + (!id ? ' is-active' : '')}
    onClick={() => choose('')}><svg viewBox="0 0 16 16" aria-hidden="true"><path d="M8 3v10M3 8h10" /></svg>{addLabel}</button>;
  return <>
    <form ref={form} inert={!!confirmation} onSubmit={event => {
      event.preventDefault();
      event.stopPropagation();
      if (!confirmation) void submit('save');
    }}>
      {topBar && <header className="ne-topbar">
        <div className="ne-topbar-brand"><h2>{title}</h2></div>
        <div className="ne-topbar-right">
          {topBar(action => guard(() => action({ id, query, scroll: list.current?.scrollTop ?? 0 })))}
          {close}
        </div>
      </header>}
      <div className="ne-split">
        <aside className="ne-rail" inert={writing.current} aria-label="已保存节点列表">
          {!topBar && <div className="ne-rail-head">
            <div className="ne-rail-title"><span>{title}</span></div><span className="ne-rail-count">{nodes.length}</span>
          </div>}
          <div className="ne-rail-controls">
            {newNode}
            {nodes.length > 6 && <div className="ne-search-wrap">
              <svg viewBox="0 0 16 16" aria-hidden="true"><circle cx="7" cy="7" r="4.8"/><path d="M11 11l3 3"/></svg>
              <input className="ne-search-input" aria-label="筛选名称或地址" placeholder="筛选名称或地址…" value={query}
                onKeyDown={e => { if (e.key === 'Enter' && !e.nativeEvent.isComposing) e.preventDefault(); }}
                onChange={e => setQuery(e.target.value)} />
              {query && <button type="button" className="ne-search-clear" aria-label="清除筛选" onClick={() => setQuery('')}>×</button>}
            </div>}
          </div>
          <div className="ne-node-list" ref={list}>
            {!visible.length && <div className="ne-rail-empty">{filter ? '没有匹配的节点' : '暂无已保存节点'}</div>}
            {visible.map(node => <button key={node.id} type="button" aria-current={node.id === id}
              className={'ne-node-item' + (node.id === id ? ' is-selected' : '')} title={describe(node)} onClick={() => choose(node.id)}>
              <span className="ne-node-meta">
                <span className="ne-node-name-row">
                  {node.online !== undefined && <i className={'ne-dot ' + (node.online ? 'online' : 'offline')} aria-label={node.online ? '在线' : '离线'} />}
                  <span className="ne-node-name">{node.title}</span>
                  {node.tag && <span className="ne-node-tag">{node.tag}</span>}
                </span>
                <span className="ne-node-sub">{node.subtitle}</span>
              </span>
              {node.id === id && <span className="ne-node-check" aria-hidden="true">✓</span>}
            </button>)}
          </div>
        </aside>
        <div className="ne-narrow-bar" inert={writing.current}>
          <select aria-label="已保存节点" value={id} onChange={e => choose(e.target.value)}>
            <option value="" disabled>{addLabel}</option>
            {nodes.map(node => <option key={node.id} value={node.id}>{describe(node)}</option>)}
          </select>
          <button className="ne-btn" type="button" onClick={() => choose('')}>＋ 新增</button>
        </div>
        <div className="ne-main">
          <header className={topBar ? 'ne-main-head-compact' : 'ne-main-head'}>
            <div className="ne-title-stack">
              <h2>{id ? currentNode?.title || id : addLabel}</h2>
              <span className="ne-mode-hint">{id ? '编辑中' : '新建'}</span>
              {dirty && <span className="ne-dirty-ind">未保存</span>}
            </div>
            {!topBar && close}
          </header>
          <div className="ne-body" ref={body}>
            {typeof headerExtra === 'function' ? headerExtra(id) : headerExtra}
            <fieldset key={draftKey} disabled={pending !== null}>{children(draft, setDraft, id, confirm)}</fieldset>
          </div>
          {error && <p className="ne-error-strip" role="alert">{error}</p>}
          <footer className="ne-footer">
            {id && remove && (!canRemove || canRemove(id)) && <button className="ne-btn ne-btn-danger-ghost" type="button" disabled={!!pending} onClick={() => void submit('delete')}>删除</button>}
            <button className="ne-btn" type="button" disabled={writing.current} onClick={() => guard(onClose)}>取消</button>
            <button className="ne-btn ne-btn-primary" type="submit" disabled={!!pending}>{pending === 'save' ? '保存中…' : saveLabel}</button>
          </footer>
        </div>
      </div>
    </form>
    {confirmation && <div className="ne-confirm-overlay" role="alertdialog" aria-modal="true" aria-label={confirmation.title}>
      <div className="ne-confirm-box">
        <h3>{confirmation.title}</h3>
        <div className="ne-confirm-actions">
          <button type="button" className="ne-btn" ref={confirmCancel} onClick={() => setConfirmation(null)}>{confirmation.cancel}</button>
          <button type="button" className="ne-btn ne-btn-danger-solid" onClick={() => {
            setConfirmation(null);
            confirmation.run();
          }}>{confirmation.accept}</button>
        </div>
      </div>
    </div>}
  </>;
}

export function KeepaliveFields({ interval, text, change }: {
  interval?: number; text?: string;
  change(fields: { keepaliveInterval?: number; keepaliveText?: string }): void;
}) {
  return <section className="ne-section">
    <h3 className="ne-section-title">空闲保活</h3>
    <div className="ne-grid-ka">
      <label>空闲间隔<span className="ne-input-unit">
        <input type="number" aria-label="空闲保活间隔（秒）" required min={MIN_KEEPALIVE_INTERVAL}
          max={MAX_KEEPALIVE_INTERVAL} step={1} value={interval ?? ''}
          onChange={e => change({ keepaliveInterval: e.target.value === '' ? undefined : Number(e.target.value) })} />
        <span>秒</span>
      </span></label>
      <label>发送内容<input aria-label="空闲保活发送内容" maxLength={2048} placeholder="留空仅发回车"
        value={text ?? ''} onChange={e => change({ keepaliveText: e.target.value.replace(/[\r\n]/g, '') })} /></label>
    </div>
    <small className="ne-hint-line">连接后在侧栏开启；留空仅发回车，手动输入自动重置计时。</small>
  </section>;
}

export function NodeNameField({ value, onChange, placeholder, required }: { value: string; onChange(value: string): void; placeholder?: string; required?: boolean }) {
  return <label>名称<input data-node-name="" value={value} onChange={e => onChange(e.target.value)} placeholder={placeholder} required={required} /></label>;
}

export function NodeHostFields({ host, port, onHostChange, onPortChange }: { host: string; port: number; onHostChange(value: string): void; onPortChange(value: number): void }) {
  return <div className="ne-grid-host">
    <label>主机<input className="is-mono" required pattern=".*\S.*" value={host} onChange={e => onHostChange(e.target.value)} /></label>
    <label>端口<input className="is-mono" type="number" min={1} max={65535} required value={port || ''} onChange={e => onPortChange(Number(e.target.value))} /></label>
  </div>;
}

export function NodeUsernameField({ value, onChange }: { value: string; onChange(value: string): void }) {
  return <label>用户名<input data-node-username="" required autoComplete="off" value={value} onChange={e => onChange(e.target.value)} /></label>;
}

export function NodePasswordFields({ password, remember, onPasswordChange, onRememberChange }: { password: string; remember: boolean; onPasswordChange(value: string): void; onRememberChange(value: boolean): void }) {
  return <>
    <label>密码<input type="password" value={password} placeholder="留空使用已保存密码" autoComplete="off" onChange={e => onPasswordChange(e.target.value)} /></label>
    <label className="ne-check-row"><input type="checkbox" checked={remember} onChange={e => onRememberChange(e.target.checked)} />保存密码</label>
  </>;
}
