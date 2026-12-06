import React, { useLayoutEffect, useRef, useState, type Dispatch, type ReactNode, type SetStateAction } from 'react';
import { createPortal } from 'react-dom';
import './NodeEditor.css';

type NodeEditorProps<T> = {
  title: string;
  nodes: { id: string; label: string }[];
  initialId: string;
  initialDraft: T;
  createDraft(): T;
  load(id: string): T | Promise<T>;
  save(draft: T, id: string): void | Promise<void>;
  remove?(id: string): boolean | void | Promise<boolean | void>;
  onClose(): void;
  headerExtra?: ReactNode | ((id: string) => ReactNode);
  children(draft: T, setDraft: Dispatch<SetStateAction<T>>, id: string): ReactNode;
};

export function NodeEditor<T>({ title, nodes, initialId, initialDraft, createDraft, load, save, remove, onClose, headerExtra, children }: NodeEditorProps<T>) {
  const [id, setId] = useState(initialId);
  const [draft, setDraft] = useState(initialDraft);
  const [draftKey, setDraftKey] = useState(0);
  const [pending, setPending] = useState<'load' | 'save' | 'delete' | null>(null);
  const [error, setError] = useState('');
  const dialog = useRef<HTMLDialogElement>(null);
  const revision = useRef(0);
  const writing = useRef(false);

  useLayoutEffect(() => {
    const element = dialog.current!;
    element.showModal();
    if (!initialId) element.querySelector<HTMLInputElement>('[data-node-name]')?.focus();
    return () => { revision.current++; element.close(); };
  }, []);

  async function select(next: string) {
    if (writing.current) return;
    const current = ++revision.current;
    setError('');
    if (!next) {
      setId('');
      setDraft(createDraft());
      setDraftKey(current);
      setPending(null);
      requestAnimationFrame(() => dialog.current?.querySelector<HTMLInputElement>('[data-node-name]')?.focus());
      return;
    }
    setPending('load');
    try {
      const loaded = await load(next);
      if (revision.current === current) {
        setId(next);
        setDraft(loaded);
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

  return createPortal(<dialog className="node-editor" ref={dialog} aria-label={title}
    onCancel={event => { event.preventDefault(); event.stopPropagation(); if (!writing.current) onClose(); }}>
    <form onSubmit={event => { event.preventDefault(); event.stopPropagation(); void submit('save'); }}>
      <header className="node-editor-heading">
        <h2>{title}</h2>
        <button type="button" aria-label="关闭节点编辑器" disabled={writing.current} onClick={onClose}>×</button>
      </header>
      <div className="node-editor-body">
        <fieldset disabled={writing.current} className="node-editor-selector">
          <div className="node-editor-picker">
            <label>已保存节点<select value={id} onChange={e => void select(e.target.value)}>
              <option value="" disabled>新增节点</option>
              {nodes.map(node => <option key={node.id} value={node.id}>{node.label}</option>)}
            </select></label>
            <button type="button" onClick={() => void select('')}>新增节点</button>
          </div>
          {typeof headerExtra === 'function' ? headerExtra(id) : headerExtra}
        </fieldset>
        <fieldset key={draftKey} className="node-editor-fields" disabled={pending !== null}>
          {children(draft, setDraft, id)}
        </fieldset>
      </div>
      {error && <p className="node-editor-error" role="alert">{error}</p>}
      <footer className="node-editor-actions">
        {id && remove && <button className="danger-button" type="button" disabled={pending !== null} onClick={() => void submit('delete')}>删除</button>}
        <button type="button" disabled={writing.current} onClick={onClose}>取消</button>
        <button className="primary" type="submit" disabled={pending !== null}>{pending === 'save' ? '保存中…' : '保存'}</button>
      </footer>
    </form>
  </dialog>, document.body);
}

export function NodeNameField({ value, onChange, placeholder, required }: { value: string; onChange(value: string): void; placeholder?: string; required?: boolean }) {
  return <label>名称<input data-node-name="" value={value} onChange={e => onChange(e.target.value)} placeholder={placeholder} required={required} /></label>;
}

export function NodeHostFields({ host, port, onHostChange, onPortChange }: { host: string; port: number; onHostChange(value: string): void; onPortChange(value: number): void }) {
  return <div className="node-editor-address">
    <label>主机<input required pattern=".*\S.*" value={host} onChange={e => onHostChange(e.target.value)} /></label>
    <label>端口<input type="number" min={1} max={65535} required value={port || ''} onChange={e => onPortChange(Number(e.target.value))} /></label>
  </div>;
}

export function NodeUsernameField({ value, onChange }: { value: string; onChange(value: string): void }) {
  return <label>用户名<input required autoComplete="off" value={value} onChange={e => onChange(e.target.value)} /></label>;
}

export function NodePasswordFields({ password, remember, onPasswordChange, onRememberChange }: { password: string; remember: boolean; onPasswordChange(value: string): void; onRememberChange(value: boolean): void }) {
  return <>
    <label>密码<input type="password" value={password} placeholder="留空使用已保存密码" autoComplete="off" onChange={e => onPasswordChange(e.target.value)} /></label>
    <label className="node-editor-check"><input type="checkbox" checked={remember} onChange={e => onRememberChange(e.target.checked)} />保存密码</label>
  </>;
}
