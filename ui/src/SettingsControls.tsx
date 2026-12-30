import React, { useLayoutEffect, useRef } from 'react';
import { createPortal } from 'react-dom';

// A separate top-layer dialog lets the original command editor open from the
// log workspace, even when its terminal toolbar is hidden.
export function SettingsModal({ label, className, onClose, children, dismissOutside = false, initialFocus }: {
  label: string;
  className: string;
  onClose(): void;
  children: React.ReactNode;
  dismissOutside?: boolean;
  initialFocus?: React.RefObject<HTMLElement | null>;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const dialog = ref.current!;
    dialog.showModal();
    initialFocus?.current?.focus({ preventScroll: true });
    return () => dialog.close();
  }, [initialFocus]);
  return createPortal(
    <dialog ref={ref} className={'viewer-modal ' + className} aria-label={label}
      onCancel={e => { e.preventDefault(); onClose(); }}
      onClick={e => { if (dismissOutside && e.target === e.currentTarget) onClose(); }}>
      {children}
    </dialog>, document.body,
  );
}

const icons = {
  settings: <><path d="M10 3h4l.8 2.1 2.1.9 2.1-.8 2.3 3.7-1.7 1.7v2.7l1.7 1.7-2.3 3.8-2.2-.8-2 .9L14 21h-4l-.8-2.1-2.1-.9-2.1.8L2.7 15l1.7-1.7v-2.7L2.7 9 5 5.2l2.1.8 2.1-.9Z"/><circle cx="12" cy="12" r="3.2"/></>,
  ssh: <><rect x="2.6" y="4" width="18.8" height="16" rx="3"/><path d="m7 9 3.2 3L7 15m6.2 0h4"/></>,
  telnet: <><path d="M3 7h16m-4-4 4 4-4 4M21 17H5m4-4-4 4 4 4"/></>,
  serial: <><path d="M4 5h16a2 2 0 0 1 2 2.4l-1.5 8A3.3 3.3 0 0 1 17.2 18H6.8a3.3 3.3 0 0 1-3.3-2.6L2 7.4A2 2 0 0 1 4 5Z"/><path d="M7 9.5h.1m4.9 0h.1m4.9 0h.1m-7.6 4h.1m4.9 0h.1" strokeWidth="2.5"/></>,
  look: <><path d="M12 3a9 9 0 1 0 0 18 2 2 0 0 0 1.55-3.2 1.96 1.96 0 0 1 1.55-3.2H17a4.5 4.5 0 0 0 4.5-4.5C21.5 6.4 17.7 3 12 3Z"/><path d="M6.6 12h.1M9 8h.1m4.2-1.1h.1m3.4 2.5h.1" strokeWidth="2.8"/></>,
  files: <><path d="M3 6a2 2 0 0 1 2-2h5l2.5 3H19a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z"/><path d="M3 10h18"/></>,
  transfer: <><path d="M5 11V5a2 2 0 0 1 2-2h7l5 5v3M13 3v6h6M8 14v8m-3-3 3 3 3-3m5 3v-8m-3 3 3-3 3 3"/></>,
  update: <><path d="M21 4v6h-6m6 0a9 9 0 1 0-2.2 8M12 8v8m-3-3 3 3 3-3"/></>,
  x: <><path d="M6 6l12 12M6 18 18 6"/></>,
  info: <><circle cx="12" cy="12" r="9"/><path d="M12 11v5M12 7.7h.01" strokeWidth="2"/></>,
  file: <><path d="M13 3H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V10ZM13 3v7h7M8 13h8m-8 4h6"/></>,
  copy: <><rect x="8" y="8" width="13" height="13" rx="2"/><path d="M15 5a2 2 0 0 0-2-2H5a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2"/></>,
  save: <><path d="M12 3v12m-5-5 5 5 5-5M4 15v4a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-4"/></>,
  stop: <><rect x="5" y="5" width="14" height="14" rx="2"/></>,
  command: <><path d="M9 9H6a3 3 0 1 1 3-3v12a3 3 0 1 1-3-3h12a3 3 0 1 1-3 3V6a3 3 0 1 1 3 3H9Z"/></>,
  chevron: <><path d="m9 6 6 6-6 6"/></>,
  check: <><path d="m4 13 5 5L20 6"/></>,
  alert: <><path d="M10.5 4.3a1.7 1.7 0 0 1 3 0l8.1 14.1A1.7 1.7 0 0 1 20.1 21H3.9a1.7 1.7 0 0 1-1.5-2.6Z"/><path d="M12 10v4m0 3h.01"/></>,
};

export function SettingsIcon({ name }: { name: keyof typeof icons }) {
  return <svg viewBox="0 0 24 24" aria-hidden="true">{icons[name]}</svg>;
}

export function SettingsSwitch({ label, text, checked, disabled, onChange }: {
  label: string;
  text?: string;
  checked: boolean;
  disabled?: boolean;
  onChange(checked: boolean): void;
}) {
  return <label className="prefs-switch">
    {text}
    <input type="checkbox" role="switch" aria-label={label} checked={checked} disabled={disabled}
      onChange={event => onChange(event.target.checked)} />
    <span aria-hidden="true" />
  </label>;
}

export function SettingsHint({ children, warning = false }: { children: React.ReactNode; warning?: boolean }) {
  return <div className={'prefs-hint' + (warning ? ' warning' : '')}>
    <SettingsIcon name={warning ? 'alert' : 'info'} /><span>{children}</span>
  </div>;
}

export function CommandSettingsLink({ onOpen }: { onOpen(): void }) {
  return <section className="prefs-section prefs-row prefs-commands">
    <div className="prefs-symbol"><SettingsIcon name="command" /></div>
    <div>
      <h3>命令按钮与分组</h3>
      <p className="prefs-sub">编辑快捷命令、管理分组或导入导出配置。</p>
    </div>
    <button type="button" onClick={onOpen}>管理命令 <SettingsIcon name="chevron" /></button>
  </section>;
}
