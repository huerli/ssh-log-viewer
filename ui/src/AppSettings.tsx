import React, { useLayoutEffect, useRef, useState } from 'react';
import { useSession, slotId, useViewer } from './session-context';
import { SettingsHint, SettingsIcon, SettingsModal, SettingsSwitch } from './SettingsControls';
import { themes, type ThemeId } from './themes';
import type { TerminalProtocol } from './types';
import './AppSettings.css';

export const terminalProtocols = ['ssh', 'telnet', 'serial'] as const;
const sections = [...terminalProtocols, 'look', 'files', 'transfer', 'update'] as const;
type Section = typeof sections[number];
const titles: Record<Section, string> = {
  ssh: 'SSH', telnet: 'Telnet', serial: '物理串口',
  look: '外观与快捷键', files: '文件与传输', transfer: '配置迁移', update: '软件更新',
};
type Shortcuts = { previous: string; next: string };
type Directories = { download: string; extract: string };

type SettingsProps = {
  initialProtocol?: TerminalProtocol;
  enabled: Record<TerminalProtocol, boolean>;
  serialPending: boolean;
  onToggle(protocol: TerminalProtocol, enabled: boolean): Promise<void>;
  theme: ThemeId;
  onTheme(theme: ThemeId): void;
  shortcuts: Shortcuts;
  onShortcuts(shortcuts: Shortcuts): void;
  directories: Directories;
  onDirectories(directories: Directories): void;
  overwriteUpload: boolean;
  uploading: boolean;
  onOverwriteUpload(enabled: boolean): void;
  exporting: boolean;
  transferMessage: string;
  onExport(): Promise<void>;
  onImport(file: File): Promise<void>;
  onClose(): void;
};

export function shortcutName(event: KeyboardEvent | React.KeyboardEvent) {
  return [
    event.ctrlKey && 'Ctrl', event.metaKey && 'Meta', event.altKey && 'Alt', event.shiftKey && 'Shift',
    event.key.length === 1 ? event.key.toUpperCase() : event.key,
  ].filter(Boolean).join('+');
}

export function AppSettings(props: SettingsProps) {
  const session = useSession();
  const api = useViewer();
  const [selected, setSelected] = useState<Section>(() =>
    props.initialProtocol ?? terminalProtocols.find(mode => props.enabled[mode]) ?? 'ssh');
  const [pending, setPending] = useState<Section | null>(null);
  const [problem, setProblem] = useState<{ section: Section; text: string }>();
  const fileInput = useRef<HTMLInputElement>(null);
  const nav = useRef<HTMLElement>(null);
  const activeTab = useRef<HTMLButtonElement>(null);
  const content = useRef<HTMLDivElement>(null);
  const protocol = terminalProtocols.find(mode => mode === selected);
  const tabId = (key: Section) => slotId(session.id, 'prefs-tab-' + key);
  const panelId = (key: Section) => slotId(session.id, 'prefs-panel-' + key);

  useLayoutEffect(() => {
    if (content.current) content.current.scrollTop = 0;
  }, [selected]);

  function navigate(event: React.KeyboardEvent) {
    const current = sections.indexOf(selected);
    const index = new Map([
      ['ArrowUp', (current + sections.length - 1) % sections.length],
      ['ArrowDown', (current + 1) % sections.length],
      ['Home', 0], ['End', sections.length - 1],
    ]).get(event.key);
    if (index === undefined) return;
    event.preventDefault();
    setSelected(sections[index]);
    nav.current?.querySelectorAll<HTMLButtonElement>('[role=tab]')[index].focus();
  }

  async function save(action: () => Promise<void>) {
    if (pending) return;
    setProblem(undefined);
    setPending(selected);
    try { await action(); }
    catch (error) { setProblem({ section: selected, text: error instanceof Error ? error.message : String(error) }); }
    finally { setPending(null); }
  }

  function assignShortcut(action: keyof Shortcuts, event: React.KeyboardEvent<HTMLInputElement>) {
    if (['Tab', 'Escape', 'Shift', 'Control', 'Alt', 'Meta'].includes(event.key)) return;
    event.preventDefault();
    event.stopPropagation();
    if (event.repeat || event.nativeEvent.isComposing) return;
    const updated = { ...props.shortcuts, [action]: shortcutName(event) };
    if (updated.previous === updated.next) {
      setProblem({ section: 'look', text: '上一个与下一个结果不能使用相同快捷键。' });
      return;
    }
    try {
      localStorage.setItem('viewer-shortcuts', JSON.stringify(updated));
      props.onShortcuts(updated);
      setProblem(undefined);
    } catch { setProblem({ section: 'look', text: '无法保存快捷键，请检查本地存储空间。' }); }
  }

  return <SettingsModal label="设置" className="preferences-modal" onClose={props.onClose} dismissOutside initialFocus={activeTab}>
    <div className="prefs-window">
      <aside className="prefs-sidebar">
        <h1><SettingsIcon name="settings" />设置</h1>
        <nav ref={nav} role="tablist" aria-label="设置分类" aria-orientation="vertical" onKeyDown={navigate}>
          {sections.map(key => <React.Fragment key={key}>
            {(key === 'ssh' || key === 'look') && <div className="prefs-group" role="presentation">
              {key === 'ssh' ? '协议与日志' : '工作区与系统'}
            </div>}
            <button ref={selected === key ? activeTab : undefined} id={tabId(key)} role="tab" aria-controls={panelId(key)}
              aria-selected={selected === key} tabIndex={selected === key ? 0 : -1}
              onClick={() => setSelected(key)}>
              <SettingsIcon name={key} />{titles[key]}
            </button>
          </React.Fragment>)}
        </nav>
        <div className="prefs-version">Log Viewer <small>v{__APP_VERSION__}</small></div>
      </aside>
      <div className="prefs-main">
        <header className="prefs-heading">
          <h2>{titles[selected]}</h2>
          {protocol && <SettingsSwitch label={'启用' + titles[protocol]} text="启用" checked={props.enabled[protocol]}
            disabled={!!pending || (protocol === 'serial' && props.serialPending)}
            onChange={value => void save(() => props.onToggle(protocol, value))} />}
          <button className="prefs-close" aria-label="关闭设置" onClick={props.onClose}><SettingsIcon name="x" /></button>
        </header>
        <div className="prefs-content" ref={content}>
          {problem?.section === selected && <p className="prefs-problem" role="alert">{problem.text}</p>}
          {/* Keep the portal hosts mounted. Each protocol retains its draft until the dialog closes. */}
          {terminalProtocols.map(mode => <div role="tabpanel" key={mode} id={panelId(mode)}
            aria-labelledby={tabId(mode)} hidden={selected !== mode}>
            {props.enabled[mode]
              ? <div id={slotId(session.id, mode + '-settings-slot')} className="prefs-terminal" />
              : <div className="prefs-disabled">
                <SettingsIcon name={mode} /><h3>{titles[mode]} 已停用</h3>
                <p className="prefs-sub">开启右上角的开关，即可使用已保存的节点和命令按钮。</p>
              </div>}
          </div>)}
          <div role="tabpanel" id={panelId('look')} aria-labelledby={tabId('look')} hidden={selected !== 'look'}>
            <section className="prefs-section">
              <h3>颜色主题</h3>
              <div className="prefs-palette">
                {themes.map(item => <button key={item.id} className="prefs-swatch" data-palette={item.id}
                  aria-pressed={props.theme === item.id} disabled={pending === 'look'}
                  onClick={() => void save(async () => {
                    await api.saveTheme(item.id);
                    props.onTheme(item.id);
                  })}>
                  <i aria-hidden="true" />
                  <strong>{item.name}{props.theme === item.id && <SettingsIcon name="check" />}</strong>
                </button>)}
              </div>
            </section>
            <section className="prefs-section">
              <h3>搜索结果快捷键</h3>
              <div className="prefs-shortcuts">
                {(['previous', 'next'] as const).map(action => {
                  const title = action === 'previous' ? '上一个结果' : '下一个结果';
                  return <label key={action}>{title}
                    <input readOnly aria-label={title + '快捷键'} value={props.shortcuts[action]}
                      onKeyDown={event => assignShortcut(action, event)} />
                  </label>;
                })}
              </div>
              <SettingsHint>点击输入框并按下快捷键，自动保存。</SettingsHint>
            </section>
          </div>
          <div role="tabpanel" id={panelId('files')} aria-labelledby={tabId('files')} hidden={selected !== 'files'}>
            <section className="prefs-section prefs-storage">
              <h3>文件存储</h3>
              {(['download', 'extract'] as const).map(kind => {
                const name = kind === 'download' ? '下载目录' : '解压目录';
                return <div key={kind} className="prefs-field">
                  <label htmlFor={slotId(session.id, 'prefs-' + kind)}>{name}</label>
                  <div className="prefs-row">
                    <input id={slotId(session.id, 'prefs-' + kind)} readOnly aria-label={'默认' + name}
                      title={props.directories[kind]} value={props.directories[kind]} />
                    <button disabled={!!pending} aria-label={'选择' + name}
                      onClick={() => void save(async () => props.onDirectories(await api.chooseDirectory(kind)))}>
                      选择目录…
                    </button>
                  </div>
                </div>;
              })}
              <p className="prefs-sub">选择后自动保存。会话日志保存在下载目录中，按协议和日期归档。</p>
            </section>
            <section className="prefs-section">
              <div className="prefs-row">
                <h3>SSH 上传时强制覆盖</h3>
                <SettingsSwitch label="强制覆盖" checked={props.overwriteUpload} disabled={props.uploading}
                  onChange={props.onOverwriteUpload} />
              </div>
              <p className="prefs-sub">关闭时跳过同名文件。开启后覆盖远程同名普通文件。</p>
            </section>
          </div>
          <div role="tabpanel" id={panelId('transfer')} aria-labelledby={tabId('transfer')} hidden={selected !== 'transfer'}>
            <section className="prefs-section">
              <h3>登录配置迁移</h3>
              <div className="prefs-row prefs-option">
                <div>导出登录配置<p className="prefs-sub">导出 SSH 和 Telnet 的主机与登录配置。</p></div>
                <button disabled={!!pending || props.exporting} onClick={() => void save(props.onExport)}>
                  <SettingsIcon name="save" />{props.exporting ? '导出中…' : '导出配置…'}
                </button>
              </div>
              <div className="prefs-row prefs-option">
                <div>导入登录配置<p className="prefs-sub">从已有配置文件追加节点，保留现有配置。</p></div>
                <button disabled={!!pending || props.exporting} onClick={() => fileInput.current?.click()}>
                  <SettingsIcon name="transfer" />导入配置…
                </button>
                <input ref={fileInput} type="file" accept=".json,application/json" aria-label="导入登录配置文件"
                  hidden onChange={e => {
                    const file = e.currentTarget.files?.[0];
                    e.currentTarget.value = '';
                    if (file) void save(() => props.onImport(file));
                  }} />
              </div>
            </section>
            <SettingsHint>迁移文件不含密码、私钥口令或 Web 令牌，导入后需重新填写。</SettingsHint>
            {!problem && props.transferMessage && <p className="prefs-message" role="status">{props.transferMessage}</p>}
          </div>
          <div role="tabpanel" id={panelId('update')} aria-labelledby={tabId('update')} hidden={selected !== 'update'}>
            <div id={slotId(session.id, 'update-settings-slot')} />
          </div>
        </div>
      </div>
    </div>
  </SettingsModal>;
}
