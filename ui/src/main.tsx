import { appendTelnetNodes, uniqueTransferName, readDirectNodes, readWebNodes, linkedProfile, updateSshLinks, type DirectNode as DirectTelnetNode, type WebNode as WebTelnetNode } from './telnetNodes';
import type { TerminalSeed } from './session-context';
import { migrateLegacyLocalStorage, useNativeFileDrop } from './tauriBridge';
import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { createRoot } from 'react-dom/client';
import type { SerialNode, TerminalProtocol, Bookmark, Doc, Entry, Profile, Row, SearchResult, ViewerEvent, LogFilter, Match, JumpProfile, LocalListing } from './types';
import { themes, resolveTheme, type ThemeId } from './themes';
import './style.css';
import { SessionContext, useSession, useViewer, slotId, telnetEndpoint, sshEndpoint, type LogSource, type SessionSeed } from './session-context';
import { TerminalPage } from './TerminalPage';
import { NodeEditor } from './NodeEditor';
import { JumpNodeEditor, SshTargetFields, emptyJump, emptySsh } from './SshNodeEditor';
import { SqliteViewer } from './SqliteViewer';
import { CaptureViewer } from './CaptureViewer';
import { UpdateControl } from './UpdateControl';
import { reliableDbSlotSize } from '../shared/reliable-db.mjs';
import { InlineReliableDbViewer, ReliableDbViewer } from './ReliableDbViewer';
import { filenamePattern } from '../shared/glob.mjs';
import { defaultLogFont, logLineHeight, resultLineHeight, logFontFamily } from '../shared/log-font.mjs';


const defaultLogDirectory = '/system/log';
const size = (bytes = 0) => bytes < 1024 ? `${bytes} B` : bytes < 1024 ** 2 ? `${(bytes / 1024).toFixed(1)} KB` : `${(bytes / 1024 ** 2).toFixed(1)} MB`;
const join = (directory: string, name: string) => `${directory.replace(/\/$/, '')}/${name}`;
const searchHistoryKey = 'ssh-log-viewer.search-history';
const sshNodesChanged = 'ssh-nodes-changed';
function notifySshNodesChanged() { window.dispatchEvent(new Event(sshNodesChanged)); }
type TransferJump = { name?: string; enabled: boolean; host: string; port: number; username: string; auth: string; keyPath: string; rememberPassword: boolean };
type TransferProfile = { name: string; host: string; port: number; username: string; auth: string; keyPath: string; rememberPassword: boolean; jumpName?: string; jump?: TransferJump };
type ConnectionTransfer = { format: 'ssh-log-viewer-connection-config'; version: 1; exportedAt: string; sshProfiles: TransferProfile[]; sshJumpProfiles: TransferJump[]; directTelnetNodes: Omit<DirectTelnetNode, 'id'>[]; webTelnetNodes: Omit<WebTelnetNode, 'id'>[] };
const connectionTransferFormat = 'ssh-log-viewer-connection-config' as const;
function exportJump(value: Partial<JumpProfile>): TransferJump {
  return { ...(value.name ? { name: String(value.name) } : {}), enabled: Boolean(value.enabled), host: String(value.host || ''), port: Number(value.port || 22), username: String(value.username || ''), auth: String(value.auth || 'password'), keyPath: String(value.keyPath || ''), rememberPassword: Boolean(value.rememberPassword) };
}
function exportProfile(value: Profile): TransferProfile {
  const jump = value.jump && (value.jump.enabled || value.jump.name?.trim() || value.jump.host?.trim() || value.jump.username?.trim()) ? exportJump(value.jump) : undefined;
  return { name: String(value.name), host: String(value.host), port: Number(value.port || 22), username: String(value.username), auth: String(value.auth || 'password'), keyPath: String(value.keyPath || ''), rememberPassword: Boolean(value.rememberPassword), ...(value.jumpName ? { jumpName: String(value.jumpName) } : {}), ...(jump ? { jump } : {}) };
}
function transferString(value: unknown, label: string, max = 2048): string {
  if (typeof value !== 'string' || !value.trim() || value.length > max) throw new Error(`${label}格式无效`);
  return value.trim();
}
function transferPort(value: unknown, label: string): number {
  const port = Number(value);
  if (!Number.isInteger(port) || port < 1 || port > 65535) throw new Error(`${label}端口无效`);
  return port;
}
function parseTransferJump(value: unknown, label: string): TransferJump {
  if (!value || typeof value !== 'object') throw new Error(`${label}格式无效`);
  const item = value as Record<string, unknown>;
  const auth = transferString(item.auth || 'password', `${label}认证方式`);
  if (!['password', 'key', 'agent'].includes(auth)) throw new Error(`${label}认证方式无效`);
  return { ...(typeof item.name === 'string' && item.name.trim() ? { name: transferString(item.name, `${label}名称`, 200) } : {}), enabled: Boolean(item.enabled), host: transferString(item.host, `${label}主机`), port: transferPort(item.port, label), username: transferString(item.username, `${label}用户名`), auth, keyPath: typeof item.keyPath === 'string' ? item.keyPath : '', rememberPassword: Boolean(item.rememberPassword) };
}
function isEmptyDisabledJump(value: unknown): boolean {
  if (!value || typeof value !== 'object') return false;
  const item = value as Record<string, unknown>;
  return !item.enabled && ![item.name, item.host, item.username].some(field => typeof field === 'string' && field.trim());
}
function parseConnectionTransfer(value: unknown): ConnectionTransfer {
  if (!value || typeof value !== 'object') throw new Error('配置文件格式无效');
  const data = value as Record<string, unknown>;
  if (data.format !== connectionTransferFormat || data.version !== 1) throw new Error('不支持的登录配置文件版本');
  const profilesValue = data.sshProfiles, jumpsValue = data.sshJumpProfiles, directValue = data.directTelnetNodes, webValue = data.webTelnetNodes;
  if (![profilesValue, jumpsValue, directValue, webValue].every(Array.isArray)) throw new Error('登录配置缺少必要分组');
  if ((profilesValue as unknown[]).length > 200 || (jumpsValue as unknown[]).length > 200 || (directValue as unknown[]).length > 200 || (webValue as unknown[]).length > 200) throw new Error('单个配置文件最多包含 200 条记录');
  const jumps = (jumpsValue as unknown[]).map((value, index) => parseTransferJump(value, `SSH 跳板机 ${index + 1}`));
  const jumpNames = new Set<string>();
  for (const jump of jumps) { const name = transferString(jump.name, 'SSH 跳板机名称', 200); if (jumpNames.has(name)) throw new Error(`SSH 跳板机名称重复：${name}`); jumpNames.add(name); jump.name = name; }
  const profiles = (profilesValue as unknown[]).map((value, index) => {
    if (!value || typeof value !== 'object') throw new Error(`SSH 连接 ${index + 1} 格式无效`);
    const item = value as Record<string, unknown>;
    const auth = transferString(item.auth || 'password', `SSH 连接 ${index + 1}认证方式`);
    if (!['password', 'key', 'agent'].includes(auth)) throw new Error(`SSH 连接 ${index + 1}认证方式无效`);
    const profile: TransferProfile = { name: transferString(item.name, `SSH 连接 ${index + 1}名称`, 200), host: transferString(item.host, `SSH 连接 ${index + 1}主机`), port: transferPort(item.port, `SSH 连接 ${index + 1}`), username: transferString(item.username, `SSH 连接 ${index + 1}用户名`), auth, keyPath: typeof item.keyPath === 'string' ? item.keyPath : '', rememberPassword: Boolean(item.rememberPassword) };
    if (typeof item.jumpName === 'string' && item.jumpName.trim()) profile.jumpName = transferString(item.jumpName, `SSH 连接 ${index + 1}跳板机名称`, 200);
    if (item.jump !== undefined && !isEmptyDisabledJump(item.jump)) profile.jump = parseTransferJump(item.jump, `SSH 连接 ${index + 1}跳板机`);
    return profile;
  });
  const directTelnetNodes = (directValue as unknown[]).map((value, index) => {
    if (!value || typeof value !== 'object') throw new Error(`Telnet 直连 ${index + 1}格式无效`);
    const item = value as Record<string, unknown>;
    return { name: typeof item.name === 'string' && item.name.trim() ? item.name.trim().slice(0, 200) : '', host: transferString(item.host, `Telnet 直连 ${index + 1}主机`), port: transferPort(item.port, `Telnet 直连 ${index + 1}`), sshProfile: item.sshProfile === undefined ? undefined : transferString(item.sshProfile, "关联 SSH 配置", 200) };
  });
  const webTelnetNodes = (webValue as unknown[]).map((value, index) => {
    if (!value || typeof value !== 'object') throw new Error(`Telnet Web 节点 ${index + 1}格式无效`);
    const item = value as Record<string, unknown>;
    let sshByDevice: Record<string, string> | undefined;
    if (item.sshByDevice !== undefined) {
      if (!item.sshByDevice || typeof item.sshByDevice !== 'object' || Array.isArray(item.sshByDevice)) throw new Error('设备关联格式无效');
      sshByDevice = Object.fromEntries(Object.entries(item.sshByDevice).map(([device, name]) =>
        [transferString(device, '设备号'), transferString(name, '关联 SSH 配置', 200)]));
    }
    return { name: typeof item.name === 'string' && item.name.trim() ? item.name.trim().slice(0, 200) : '', sshByDevice, address: transferString(item.address, `Telnet Web 节点 ${index + 1}地址`), username: transferString(item.username, `Telnet Web 节点 ${index + 1}用户名`), rememberPassword: Boolean(item.rememberPassword) };
  });
  return { format: connectionTransferFormat, version: 1, exportedAt: typeof data.exportedAt === 'string' ? data.exportedAt : '', sshProfiles: profiles, sshJumpProfiles: jumps, directTelnetNodes, webTelnetNodes };
}
function readSearchHistory(): string[] {
  try {
    const saved: unknown = JSON.parse(localStorage.getItem(searchHistoryKey) || '[]');
    return Array.isArray(saved) ? [...new Set(saved.filter((item): item is string => typeof item === 'string' && !!item.trim() && item.length <= 2048))].slice(0, 30) : [];
  } catch { return []; }
}
const remotePathHistoryKey = 'viewer-remote-path-history';
function readRemotePathHistory(): string[] {
  try {
    const saved: unknown = JSON.parse(localStorage.getItem(remotePathHistoryKey) || '[]');
    return Array.isArray(saved) ? [...new Set(saved.filter((item): item is string => typeof item === 'string' && !!item.trim() && item.length <= 4096))].slice(0, 30) : [];
  } catch { return []; }
}
const remotePathFavoritesKey = 'viewer-remote-path-favorites';
function readRemotePathFavorites(): string[] {
  try {
    const saved: unknown = JSON.parse(localStorage.getItem(remotePathFavoritesKey) || '[]');
    return Array.isArray(saved) ? [...new Set(saved.filter((item): item is string => typeof item === 'string' && !!item.trim() && item.length <= 4096))] : [];
  } catch { return []; }
}
function SearchHistoryInput({ inputRef, query, onChange, history, onClear }: { inputRef: React.RefObject<HTMLInputElement | null>; query: string; onChange: (value: string) => void; history: string[]; onClear: () => void }) {
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(-1);
  const visible = open && !query && history.length > 0;
  function choose(value: string) { onChange(value); setOpen(false); setActive(-1); inputRef.current?.focus(); }
  return <div className="search-history-input" onBlur={e => { if (!e.currentTarget.contains(e.relatedTarget as Node | null)) { setOpen(false); setActive(-1); } }}>
    <input ref={inputRef} role="combobox" name="search-query" aria-label="搜索全文关键词或正则表达式" aria-autocomplete="none" aria-expanded={visible} aria-controls={visible ? 'search-history-list' : undefined} aria-activedescendant={visible && active >= 0 ? `search-history-${active}` : undefined} autoComplete="off" title="普通搜索支持 * 匹配同一行内的任意内容；勾选正则后按正则表达式搜索" placeholder="搜索全文关键词或正则表达式…" value={query} onFocus={() => { setOpen(true); setActive(-1); }} onClick={() => setOpen(true)} onChange={e => { onChange(e.target.value); setOpen(true); setActive(-1); }} onKeyDown={e => {
      if (e.key === 'Escape') { setOpen(false); setActive(-1); }
      else if (!query && history.length && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) { e.preventDefault(); setOpen(true); setActive(index => e.key === 'ArrowDown' ? (index + 1) % history.length : (index <= 0 ? history.length : index) - 1); }
      else if (visible && active >= 0 && e.key === 'Enter') { e.preventDefault(); choose(history[active]); }
    }} />
    {visible && <div className="search-history-dropdown"><div className="search-history-heading"><span>搜索历史</span><button type="button" onClick={() => { onClear(); setOpen(false); inputRef.current?.focus(); }}>清空搜索历史</button></div><div id="search-history-list" role="listbox" aria-label="搜索历史">{history.map((item, index) => <button id={`search-history-${index}`} key={item} type="button" role="option" aria-selected={active === index} title={item} onMouseEnter={() => setActive(index)} onClick={() => choose(item)}>{item}</button>)}</div></div>}
  </div>;
}
function SidebarDivider({ side, panelId, collapsed, onToggle }: {
  side: 'left' | 'right';
  panelId: string;
  collapsed: boolean;
  onToggle: () => void;
}) {
  const drag = useRef<{ pointerId: number; startX: number; threshold: number } | null>(null);
  const [willToggle, setWillToggle] = useState(false);
  const label = side === 'left' ? '连接栏' : '下载栏';
  const direction = (side === 'left' ? -1 : 1) * (collapsed ? -1 : 1);
  const action = collapsed ? '展开' : '收起';

  function crossesThreshold(clientX: number) {
    return drag.current !== null && (clientX - drag.current.startX) * direction >= drag.current.threshold;
  }

  function resetDrag() {
    drag.current = null;
    setWillToggle(false);
  }

  return <div
    className={`sidebar-divider sidebar-divider-${side}`}
    data-snap={willToggle ? '' : undefined}
    role="separator"
    tabIndex={0}
    aria-orientation="vertical"
    aria-label={label}
    aria-controls={panelId}
    aria-valuenow={collapsed ? 0 : 100}
    aria-valuetext={collapsed ? '已收起' : '已展开'}
    title={`向${direction < 0 ? '左' : '右'}拖动以${action}${label}`}
    onPointerDown={event => {
      if (!event.isPrimary || event.button !== 0) return;
      event.currentTarget.setPointerCapture(event.pointerId);
      const distanceToEdge = direction < 0 ? event.clientX : window.innerWidth - event.clientX;
      drag.current = { pointerId: event.pointerId, startX: event.clientX, threshold: Math.min(24, Math.max(4, distanceToEdge - 2)) };
    }}
    onPointerMove={event => {
      if (drag.current?.pointerId === event.pointerId) setWillToggle(crossesThreshold(event.clientX));
    }}
    onPointerUp={event => {
      if (drag.current?.pointerId !== event.pointerId) return;
      const toggle = crossesThreshold(event.clientX);
      resetDrag();
      if (toggle) onToggle();
    }}
    onLostPointerCapture={event => {
      if (drag.current?.pointerId === event.pointerId) resetDrag();
    }}
    onKeyDown={event => {
      if (event.key === 'Escape' && drag.current) {
        event.currentTarget.releasePointerCapture(drag.current.pointerId);
        resetDrag();
      } else if (!drag.current && !event.repeat && (event.key === 'Enter' || event.key === (direction < 0 ? 'ArrowLeft' : 'ArrowRight'))) {
        event.preventDefault();
        onToggle();
      }
    }}
  />;
}

const fileRowHeight = 33;
const fileOverscan = 8;

function FileEntryRows({ entries, directory, selected, onSelect, onOpen }: {
  entries: Entry[];
  directory: string;
  selected: string;
  onSelect(entry: Entry, path: string): void;
  onOpen(entry: Entry, path: string): void;
}) {
  const rowsRef = useRef<HTMLDivElement>(null);
  const [view, setView] = useState({ first: 0, count: 32 });
  useLayoutEffect(() => {
    const rows = rowsRef.current!;
    const viewport = rows.parentElement!;
    function measure() {
      const height = viewport.clientHeight;
      if (!height) return;
      const first = Math.max(0, Math.floor((viewport.scrollTop - rows.offsetTop) / fileRowHeight) - fileOverscan);
      const count = Math.ceil(height / fileRowHeight) + fileOverscan * 2 + 1;
      setView(previous => previous.first === first && previous.count === count ? previous : { first, count });
    }
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(viewport);
    viewport.addEventListener('scroll', measure, { passive: true });
    return () => { observer.disconnect(); viewport.removeEventListener('scroll', measure); };
  }, []);
  const start = Math.min(view.first, Math.max(0, entries.length - view.count));
  return <div ref={rowsRef} style={{ height: entries.length * fileRowHeight, paddingTop: start * fileRowHeight }}>
    {entries.slice(start, start + view.count).map(entry => {
      const path = join(directory, entry.name);
      return <button key={entry.name} className={`file-entry${selected === path ? ' selected' : ''}`}
        style={{ height: fileRowHeight }} title={`${entry.name}\n${new Date(entry.mtime * 1000).toLocaleString()}`}
        onClick={() => onSelect(entry, path)} onDoubleClick={() => onOpen(entry, path)}>
        <span className={entry.directory ? 'folder' : 'file'}>{entry.directory ? '▸' : '≡'}</span>
        <span>{entry.name}</span><small>{entry.directory ? '' : size(entry.size)}</small>
      </button>;
    })}
  </div>;
}

type DownloadNode = { folders: Map<string, DownloadNode>; path: string; files: { name: string; path: string }[] };
function DownloadedFiles({ panelId, paths, autoExpandPaths, directories, selected, disabled, onOpen, onRefresh, onError, onOpenFolder }: { panelId: string; paths: string[]; autoExpandPaths: string[]; directories: { download: string; extract: string }; selected?: string; disabled: boolean; onOpen: (file: string) => void; onRefresh: () => void; onError: (error: string) => void; onOpenFolder: (path: string) => void }) {
  const api = useViewer();
  const [menu, setMenu] = useState<{ path: string; folder: boolean; x: number; y: number } | null>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!menu) return;
    const dismiss = (event: Event) => { if (!menuRef.current?.contains(event.target as Node)) setMenu(null); };
    const key = (event: KeyboardEvent) => { if (event.key === 'Escape') setMenu(null); };
    document.addEventListener('pointerdown', dismiss);
    document.addEventListener('keydown', key);
    window.addEventListener('blur', dismiss);
    return () => { document.removeEventListener('pointerdown', dismiss); document.removeEventListener('keydown', key); window.removeEventListener('blur', dismiss); };
  }, [menu]);
  const parentFolder = (file: string) => file.replace(/\\/g, '/').replace(/\/[^/]+$/, '') || '/';
  const showMenu = (event: React.MouseEvent, path: string, folder: boolean) => {
    event.preventDefault(); event.stopPropagation();
    setMenu({ path, folder, x: event.clientX, y: event.clientY });
  };
  const [filter, setFilter] = useState('');
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  useEffect(() => {
    setExpanded(previous => {
      const next = new Set(previous);
      for (const file of autoExpandPaths) {
        const parts = file.replace(/\\/g, '/').split('/');
        for (let i = 1; i < parts.length; i++) next.add(parts.slice(0, i).join('/'));
      }
      return next;
    });
  }, [autoExpandPaths]);
  const tree = useMemo(() => {
    const tree: DownloadNode = { path: '', folders: new Map(), files: [] };
    const roots = [directories.download, directories.extract].map(root => root.replace(/\\/g, '/').replace(/\/$/, ''));
    for (const file of paths) {
      const normalized = file.replace(/\\/g, '/');
      const root = roots.find(root => normalized.startsWith(root + '/'));
      const relative = root ? normalized.slice(root.length + 1) : normalized.replace(/^\//, '');
      if (filter && !relative.toLowerCase().includes(filter.toLowerCase())) continue;
      const parts = relative.split('/');
      let node = tree;
      for (let index = 0; index < parts.length - 1; index++) {
        const part = parts[index];
        if (!node.folders.has(part)) node.folders.set(part, { folders: new Map(), files: [], path: root ? `${root}/${parts.slice(0, index + 1).join('/')}` : `/${parts.slice(0, index + 1).join('/')}` });
        node = node.folders.get(part)!;
      }
      node.files.push({ name: parts[parts.length - 1], path: file });
    }
    return tree;
  }, [paths, directories, filter]);
  function render(node: DownloadNode): React.ReactNode {
    return <>{[...node.folders].map(([name, child]) => {
      const path = child.path;
      const open = Boolean(filter) || expanded.has(path);
      return <details key={name} open={open} onToggle={event => {
        const isOpen = event.currentTarget.open;
        setExpanded(previous => {
          if (previous.has(path) === isOpen) return previous;
          const next = new Set(previous);
          if (isOpen) next.add(path); else next.delete(path);
          return next;
        });
      }}>
        <summary title={name} onContextMenu={event => showMenu(event, path, true)}>{name}</summary>
        {open && <div className="download-tree-children">{render(child)}</div>}
      </details>;
    })}{node.files.map(file => <button key={file.path} className={`download-tree-file ${selected === file.path ? 'active' : ''}`} title={file.path} disabled={disabled} onContextMenu={e => showMenu(e, file.path, false)} onClick={() => onOpen(file.path)}><span>≡</span><span>{file.name}</span></button>)}</>;
  }
  return <aside id={panelId} className="downloads-panel" aria-label="已下载文件"><div className="panel-title">已下载文件 <span>{paths.length}</span><button aria-label="刷新已下载文件" onClick={onRefresh}>↻</button></div><input aria-label="筛选已下载文件" placeholder="筛选文件名或文件夹…" value={filter} onChange={e => setFilter(e.target.value)} /><div className="download-tree">{render(tree)}{!tree.folders.size && !tree.files.length && <p className="hint">{paths.length ? '没有匹配的文件' : '暂无已下载文件'}</p>}</div>{menu && <div ref={menuRef} className="text-context-menu" role="menu" aria-label="已下载文件操作" style={{ left: Math.max(4, Math.min(menu.x, window.innerWidth - 244)), top: Math.max(4, Math.min(menu.y, window.innerHeight - 110)) }}>
    <button role="menuitem" autoFocus onClick={() => { const folder = menu.folder ? menu.path : parentFolder(menu.path); setMenu(null); void api.openFolder(folder).catch(error => onError(String(error))); }}>在资源管理器中打开</button>
    <button role="menuitem" disabled={disabled} onClick={() => { const folder = menu.folder ? menu.path : parentFolder(menu.path); setMenu(null); onOpenFolder(folder); }}>在左侧打开</button>
  </div>}</aside>;
}
const palette = ['#fbbf24', '#60a5fa', '#c084fc', '#34d399'];
const MAX_HIGHLIGHTS_PER_LINE = 128;

function buildHighlighter(words: string[], sensitive: boolean) {
  const normalize = (word: string) => sensitive ? word : word.toLocaleLowerCase();
  const seen = new Set<string>();
  const tokens = words.filter(word => {
    if (!word) return false;
    const key = normalize(word);
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  }).sort((a, b) => b.length - a.length);
  if (!tokens.length) return null;
  const escaped = tokens.map(t => t.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'));
  const pattern = new RegExp(escaped.join('|'), sensitive ? 'g' : 'gi');
  const colors = new Map(tokens.map((token, i) => [normalize(token), palette[i % palette.length]]));
  return { pattern, colors, normalize };
}

function Highlight({ text, highlighter }: { text: string; highlighter: ReturnType<typeof buildHighlighter> }) {
  const visible = text.slice(0, 12000);
  const parts: React.ReactNode[] = [];
  let end = 0;
  if (highlighter) {
    let highlighted = 0;
    for (const { 0: value, index } of visible.matchAll(highlighter.pattern)) {
      const color = highlighter.colors.get(highlighter.normalize(value));
      if (color === undefined) continue;
      if (index > end) parts.push(visible.slice(end, index));
      parts.push(<mark key={index} style={{ background: color }}>{value}</mark>);
      end = index + value.length;
      // Keep the remaining text selectable without creating a DOM node for each repeated match.
      if (++highlighted === MAX_HIGHLIGHTS_PER_LINE) break;
    }
  }
  return <>{parts}{visible.slice(end)}{text.length > visible.length && ' … [超长行显示已截断]'}</>;
}

function LogView({ doc, words, sensitive, bookmarks, jump, filter, onContext, onSelect, onError, onBottomChange, rowHeight, selectedLine, visible }:  {
  selectedLine: number | null;
  visible: boolean;
  doc: Doc; words: string[]; sensitive: boolean; bookmarks: Bookmark[]; jump: { line: number; token: number; query?: string; regex?: boolean; caseSensitive?: boolean };
  onSelect(line: number): void; onError(message: string): void;
  filter: LogFilter | null; onContext(text: string, x: number, y: number): void;
  rowHeight: number;
  onBottomChange(bottom: boolean): void;
}) {
  const api = useViewer();
  const viewport = useRef<HTMLDivElement>(null);
  const horizontalJump = useRef(-1);
  const scrollPosition = useRef({ top: 0, left: 0 });
  const scrollLayout = useRef<{ id: string; token: number; ready: boolean; filter?: string; maxStart: number; range: number } | null>(null);
  const [scroll, setScroll] = useState(0);
  const [height, setHeight] = useState(600);
  const [rows, setRows] = useState<Row[]>([]);
  const highlighter = useMemo(() => buildHighlighter(words, sensitive), [words, sensitive]);
  const count = filter ? filter.count : doc.ready ? doc.lines : doc.preview?.length || 0;
  const totalHeight = Math.min(8000000, Math.max(height, count * rowHeight));
  const visibleCount = Math.max(1, Math.floor(height / rowHeight));
  const maxStart = Math.max(0, count - visibleCount);
  const start = Math.min(maxStart, Math.floor(scroll / Math.max(1, totalHeight - height) * maxStart));
  const needed = Math.max(0, start - 30);
  const shown = rows.filter(row => (row.position ?? row.line) >= start && (row.position ?? row.line) <= start + visibleCount + 1);
  const hasRows = shown.length > 0;
  useEffect(() => { setRows([]); }, [doc.id, filter?.token]);
  useEffect(() => {
    const observer = new ResizeObserver(([entry]) => {
      if (entry.contentRect.height > 0) setHeight(entry.contentRect.height);
    });
    if (viewport.current) observer.observe(viewport.current);
    return () => observer.disconnect();
  }, []);
  useLayoutEffect(() => {
    const previous = scrollLayout.current;
    const range = Math.max(0, totalHeight - height);
    const explicitJump = !previous || previous.id !== doc.id || previous.token !== jump.token || previous.ready !== doc.ready || previous.filter !== filter?.token;
    // A resize (including horizontal scrollbar changes) must not replay the last jump.
    const line = explicitJump ? jump.line : scrollPosition.current.top / Math.max(1, previous.range) * previous.maxStart;
    const top = Math.min(maxStart, Math.max(0, line)) / Math.max(1, maxStart) * range;
    scrollLayout.current = { id: doc.id, token: jump.token, ready: doc.ready, filter: filter?.token, maxStart, range };
    scrollPosition.current.top = top;
    if (visible && viewport.current) viewport.current.scrollTop = top;
    setScroll(top);
  }, [jump, doc.id, doc.ready, filter?.token, rowHeight, height, visible]);
  useLayoutEffect(() => {
    if (visible && hasRows && viewport.current) viewport.current.scrollLeft = scrollPosition.current.left;
  }, [visible, hasRows]);
  useEffect(() => {
    let active = true;
    if (!doc.ready) { setRows((doc.preview || []).map((text, line) => ({ text, line }))); return; }
    const timer = setTimeout(() => {
      api.page(doc.id, needed, visibleCount + 70, filter?.token).then(data => { if (active) setRows(data); }).catch(e => { if (active) onError(e.message); });
    }, 20);
    return () => { active = false; clearTimeout(timer); };
  }, [doc.id, doc.lines, doc.ready, filter?.token, needed, visibleCount]);
  useLayoutEffect(() => {
    const view = viewport.current;
    const content = view?.querySelector(`[data-line="${jump.line}"] .line-content`);
    if (!visible || !view || !content || !jump.query || horizontalJump.current === jump.token) return;
    const text = content.textContent || '';
    let at = -1, length = 0;
    try {
      if (jump.regex || jump.query.includes('*')) {
        const pattern = jump.regex ? jump.query : jump.query.split('*').map(part => part.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('.*?');
        const found = new RegExp(pattern, jump.caseSensitive ? '' : 'i').exec(text);
        if (found) { at = found.index; length = found[0].length; }
      } else {
        at = jump.caseSensitive ? text.indexOf(jump.query) : text.toLocaleLowerCase().indexOf(jump.query.toLocaleLowerCase());
        length = jump.query.length;
      }
    } catch { return; }
    if (at < 0) return;
    const walker = document.createTreeWalker(content, NodeFilter.SHOW_TEXT);
    let offset = 0, node;
    while ((node = walker.nextNode())) {
      const size = node.textContent?.length || 0;
      if (offset + size > at) {
        const range = document.createRange();
        range.setStart(node, at - offset);
        range.setEnd(node, Math.min(size, at - offset + Math.max(1, length)));
        const bounds = range.getBoundingClientRect();
        const box = view.getBoundingClientRect();
        view.scrollLeft = Math.max(0, view.scrollLeft + bounds.left - box.left - 100);
        horizontalJump.current = jump.token;
        break;
      }
      offset += size;
    }
  }, [rows, jump, height, visible]);
  const flashJump = jump.token > 0;
  return <div className="log-viewport" ref={viewport} onCopy={e => {
    const selection = window.getSelection();
    if (!selection?.rangeCount || selection.isCollapsed) return;
    const range = selection.getRangeAt(0);
    if (!viewport.current?.contains(range.commonAncestorContainer)) return;
    const fragment = range.cloneContents();
    fragment.querySelectorAll('.line-number').forEach(node => node.remove());
    const lines = [...fragment.querySelectorAll('.log-row')];
    const text = lines.length ? lines.map(line => line.textContent || '').join('\n') : fragment.textContent || '';
    e.preventDefault();
    e.clipboardData.setData('text/plain', text);
  }} onScroll={e => {
    const view = e.currentTarget;
    if (!visible || !view.clientHeight) return;
    scrollPosition.current.top = view.scrollTop;
    // Rows beyond the current buffer may take a moment to load, during which the viewport has no horizontal range.
    if (hasRows) scrollPosition.current.left = view.scrollLeft;
    setScroll(view.scrollTop);
    onBottomChange(view.scrollHeight - view.clientHeight - view.scrollTop <= 4);
  }}>
    <div style={{ height: totalHeight, position: 'relative' }}>
      <div className="log-rows" style={{ top: Math.min(scroll, totalHeight - height), height, overflow: 'hidden', overflowAnchor: 'none' }}>
        {shown.map(row => {
          const bookmark = bookmarks.find(b => b.line === row.line);
          const level = /\b(ERROR|FATAL)\b/.test(row.text) ? 'error-line' : /\bWARN(?:ING)?\b/.test(row.text) ? 'warn-line' : '';
          return <div key={row.line === jump.line ? `${row.line}:${jump.token}` : row.line} data-line={row.line} className={`log-row ${level} ${selectedLine === row.line ? 'selected-line' : ''} ${flashJump && row.line === jump.line ? 'jump-highlight' : ''}`} style={{ borderLeftColor: bookmark?.color || 'transparent' }}>
            <button className="line-number" aria-pressed={selectedLine === row.line} title={doc.ready ? '点击选择此行，再添加标注' : '缓存完成后可添加标注'} onClick={() => doc.ready && onSelect(row.line)}>{bookmark ? '◆ ' : ''}{doc.ready ? row.line + 1 : '·'}</button>
            <span className="line-content" onContextMenu={e => {
              const selection = window.getSelection();
              const inside = selection?.anchorNode && viewport.current?.contains(selection.anchorNode) && selection.focusNode && viewport.current.contains(selection.focusNode);
              const text = inside && selection?.toString() ? selection.toString() : (e.target as HTMLElement).closest('mark')?.textContent || '';
              if (!text) return;
              e.preventDefault();
              if (text.length > 2048 || /[\r\n]/.test(text)) { onError('请选择单行内、不超过 2048 字符的文本'); return; }
              onContext(text, e.clientX, e.clientY);
            }}><Highlight text={row.text} highlighter={highlighter} />{(row.truncated || row.displayTruncated) && <em> [超长行显示已截断]</em>}</span>
          </div>;
        })}
        {!count && <p className="empty-inline">{filter ? '没有包含该字符串的日志行' : doc.ready ? '文件为空' : '正在准备日志…'}</p>}
      </div>
    </div>
  </div>;
}

function SearchRows({ results, onJump, rowHeight, searching, onCopy, onError, scrollPosition }: { onCopy: () => void; onError: (error: string) => void; searching: boolean; results: SearchResult | null; onJump(match: Match): void; rowHeight: number; scrollPosition: React.RefObject<{ top: number; left: number }> }) {
  const api = useViewer();
  const { active: tabActive } = useSession();
  const viewport = useRef<HTMLDivElement>(null);
  const [top, setTop] = useState(() => scrollPosition.current.top);
  const [height, setHeight] = useState(180);
  useEffect(() => {
    const observer = new ResizeObserver(entries => {
      if (entries[0].contentRect.height > 0) setHeight(entries[0].contentRect.height);
    });
    if (viewport.current) observer.observe(viewport.current);
    return () => observer.disconnect();
  }, []);
  useLayoutEffect(() => {
    if (results) return;
    scrollPosition.current = { top: 0, left: 0 };
    setTop(0);
    if (viewport.current) { viewport.current.scrollTop = 0; viewport.current.scrollLeft = 0; }
  }, [results === null, scrollPosition]);
  useLayoutEffect(() => {
    if (tabActive && viewport.current) {
      viewport.current.scrollTop = scrollPosition.current.top;
      viewport.current.scrollLeft = scrollPosition.current.left;
    }
  }, [tabActive, scrollPosition]);
  const [copyMenu, setCopyMenu] = useState<{ x: number; y: number; text: string; selected: boolean } | null>(null);
  useEffect(() => {
    if (!copyMenu) return;
    const close = () => setCopyMenu(null);
    const key = (e: KeyboardEvent) => { if (e.key === 'Escape') close(); };
    document.addEventListener('pointerdown', close); document.addEventListener('keydown', key);
    return () => { document.removeEventListener('pointerdown', close); document.removeEventListener('keydown', key); };
  }, [copyMenu]);
  useEffect(() => setCopyMenu(null), [results === null, top]);
  function selectedText(row: HTMLElement): string {
    const text = row.querySelector('.search-result-text');
    const selection = window.getSelection();
    return selection && !selection.isCollapsed && text?.contains(selection.anchorNode) && text.contains(selection.focusNode) ? selection.toString() : '';
  }
  async function copy(text: string) {
    setCopyMenu(null);
    try { await api.copyText(text); window.dispatchEvent(new Event('viewer-copied')); onCopy(); } catch (error) { onError(error instanceof Error ? error.message : String(error)); }
  }
  const matches = results?.matches || [];
  const start = Math.max(0, Math.floor(top / rowHeight) - 6);
  const end = Math.min(matches.length, start + Math.ceil(height / rowHeight) + 14);
  return <div className="result-list search-results" ref={viewport} onScroll={e => {
    if (!tabActive || !e.currentTarget.clientHeight) return;
    scrollPosition.current = { top: e.currentTarget.scrollTop, left: e.currentTarget.scrollLeft };
    setTop(e.currentTarget.scrollTop);
  }}>
    <div className="search-result-rows" style={{ paddingTop: start * rowHeight, paddingBottom: Math.max(0, matches.length - end) * rowHeight }}>
      {matches.slice(start, end).map(match => <div className="search-result-row" key={`${match.file || ''}:${match.line}`} onContextMenu={e => { e.preventDefault(); const selected = selectedText(e.currentTarget); setCopyMenu({ x: e.clientX, y: e.clientY, text: selected || match.text, selected: Boolean(selected) }); }} onKeyDown={e => { if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'c') { e.preventDefault(); void copy(selectedText(e.currentTarget) || match.text); } }}><button className="result" onClick={e => { if (!selectedText(e.currentTarget)) onJump(match); }}><small>第 {match.line + 1} 行</small>{match.file && <label className="result-file" title={match.file}>{match.file.split('/').pop()}</label>}<span className="search-result-text">{match.text}</span></button><button className="copy-search-result" aria-label={`复制第 ${match.line + 1} 行日志`} title="复制选中文本；未选中则复制整条日志" onPointerDown={e => e.preventDefault()} onClick={e => void copy(selectedText(e.currentTarget.parentElement!) || match.text)}>复制</button></div>)}
    </div>
    {copyMenu && <div className="text-context-menu" role="menu" aria-label="搜索结果操作" style={{ left: Math.max(4, Math.min(copyMenu.x, window.innerWidth - 244)), top: Math.max(4, Math.min(copyMenu.y, window.innerHeight - 64)) }} onPointerDown={e => { e.preventDefault(); e.stopPropagation(); }}><button role="menuitem" onClick={() => void copy(copyMenu.text)}>{copyMenu.selected ? '复制选中内容' : '复制整条日志'}</button></div>}
    {searching && !matches.length && <p className="empty-inline">正在搜索，匹配结果将实时显示…</p>}
    {!searching && !results && <p className="empty-inline">选中日志文本后按 Ctrl+F 搜索，点击结果跳转到日志上下文。</p>}
    {!searching && results?.count === 0 && <p className="empty-inline">未找到匹配内容</p>}
  </div>;
}

const terminalProtocols = ['ssh', 'telnet', 'serial'] as const;
const protocolName = { ssh: 'SSH', telnet: 'Telnet', serial: '物理串口' };

function App({ seed, theme, setTheme, restoreTheme, serialEnabled, restoreSerial, toggleSerial, serialPending }: {
  serialEnabled: boolean;
  restoreSerial(enabled: boolean): void;
  toggleSerial(enabled: boolean): Promise<void>;
  serialPending: boolean;
  seed?: SessionSeed;
  theme: ThemeId;
  setTheme: (theme: ThemeId) => void;
  restoreTheme: (theme: ThemeId) => void;
}) {
  const api = useViewer();
  const session = useSession();
  const [settingsReady, setSettingsReady] = useState(false);
  const autoStarted = useRef<SessionSeed | undefined>(undefined);
  const connectButton = useRef<HTMLButtonElement>(null);
  const sshConnectLock = useRef(false);
  const lastSshProfile = useRef<Profile | undefined>(seed?.kind === 'ssh' ? seed.profile : undefined);
  const [telnetPage, setTelnetPage] = useState(seed?.kind === 'ssh' || seed?.kind === 'telnet' || seed?.kind === 'serial');
  const [networkEnabled, setFeatureEnabled] = useState({ ssh: false, telnet: true });
  const featureEnabled = { ...networkEnabled, serial: serialEnabled };
  const [terminalMode, setTerminalMode] = useState<TerminalProtocol>(seed && seed.kind !== 'log' ? seed.kind : 'telnet');
  const modeVersion = useRef(0);
  const [modeSwitching, setModeSwitching] = useState(false);
  useEffect(() => {
    if (session.active && (seed?.kind === 'ssh' || seed?.kind === 'telnet' || seed?.kind === 'serial')) { setTerminalMode(seed.kind); setTelnetPage(true); }
  }, [session.active]);
  async function showTerminal(mode: TerminalProtocol) {
    if (!featureEnabled[mode]) return;
    if (mode === terminalMode && !modeSwitching) { setTelnetPage(true); return; }
    const version = ++modeVersion.current;
    setModeSwitching(true);
    try {
      await api.terminalMode(mode);
      if (version === modeVersion.current) { setTerminalMode(mode); setTelnetPage(true); }
    } catch (error) { fail(error); }
    finally { if (version === modeVersion.current) setModeSwitching(false); }
  }
  const [font, setFont] = useState(defaultLogFont);
  const [fontDraft, setFontDraft] = useState(defaultLogFont);
  const [fontSettings, setFontSettings] = useState(false);
  const [fontSaving, setFontSaving] = useState(false);
  const [profile, setProfile] = useState<Profile>(seed?.kind === 'ssh' ? seed.profile : emptySsh);
  const [jumpPrompt, setJumpPrompt] = useState<{ target: Profile; id: string; jump: JumpProfile; error?: string } | null>(null);
  const [sshEditor, setSshEditor] = useState<{ id: string; draft: Profile; hint?: string } | null>(null);
  const [jumpProfiles, setJumpProfiles] = useState<JumpProfile[]>([]);
  const [profiles, setProfiles] = useState<Profile[]>([]);
  const [selectedProfile, setSelectedProfile] = useState(seed?.kind === 'ssh' ? seed.profile.name : '');
  const [loadingProfile, setLoadingProfile] = useState('');
  const profileLoadToken = useRef(0);
  const [connection, setConnection] = useState('');
  const [linked, setLinked] = useState<{ label: string; error?: string }>();
  const linkedTarget = useRef<TerminalSeed | undefined>(undefined);
  const linkEditor = useRef<(() => void) | null>(null);
  const linkVersion = useRef(0);
  const linkClosing = useRef<Promise<unknown>>(Promise.resolve());
  useLayoutEffect(() => () => { linkVersion.current++; }, []);
  const [connecting, setConnecting] = useState(false);
  const [disconnecting, setDisconnecting] = useState(false);
  const [directory, setDirectory] = useState(defaultLogDirectory);
  const [pathInput, setPathInput] = useState(defaultLogDirectory);
  const [remotePathHistory, setRemotePathHistory] = useState(readRemotePathHistory);
  const [remotePathFavorites, setRemotePathFavorites] = useState(readRemotePathFavorites);
  const [pathSuggestionsOpen, setPathSuggestionsOpen] = useState(false);
  useEffect(() => { if (session.active) setRemotePathFavorites(readRemotePathFavorites()); }, [session.active]);
  function toggleRemotePathFavorite() {
    const path = pathInput.trim();
    if (!path || path.length > 4096) return;
    const saved = readRemotePathFavorites();
    const next = saved.includes(path) ? saved.filter(item => item !== path) : [...saved, path];
    try { localStorage.setItem(remotePathFavoritesKey, JSON.stringify(next)); }
    catch { setError('无法保存常用位置，请检查本地存储是否可用'); return; }
    setRemotePathFavorites(next);
  }
  const [entries, setEntries] = useState<Entry[]>([]);
  const [fileSource, setFileSource] = useState<'remote' | 'local'>('remote');
  const [localListing, setLocalListing] = useState<LocalListing | null>(null);
  const [localPathInput, setLocalPathInput] = useState('');
  const localMode = fileSource === 'local';
  const browseDirectory = localMode ? localListing?.path || '' : directory;
  const fileListRef = useRef<HTMLDivElement>(null);
  const fileListScrollTop = useRef(0);
  useLayoutEffect(() => {
    fileListScrollTop.current = 0;
    if (fileListRef.current) fileListRef.current.scrollTop = 0;
  }, [browseDirectory, fileSource]);
  useLayoutEffect(() => {
    if (fileListRef.current) fileListRef.current.scrollTop = fileListScrollTop.current;
  }, [session.fileBrowserHost, session.fileBrowserOwner, session.active, session.leftCollapsed, localMode]);
  const browseEntries = localMode ? localListing?.entries || [] : entries;
  const canBrowse = localMode ? Boolean(localListing) : Boolean(connection);
  const [filePattern, setFilePattern] = useState('');
  const [filenameFromSelection, setFilenameFromSelection] = useState(false);
  const [selectionListPattern, setSelectionListPattern] = useState('');
  const activePattern = filenameFromSelection ? selectionListPattern : filePattern;
  const [directories, setDirectories] = useState({ download: '', extract: '' });
  const [resultIndex, setResultIndex] = useState(-1);
  const [shortcuts, setShortcuts] = useState(() => {
    try { return { next: 'F3', previous: 'Shift+F3', ...JSON.parse(localStorage.getItem('viewer-shortcuts') || '{}') }; }
    catch { return { next: 'F3', previous: 'Shift+F3' }; }
  });
  const [directorySettings, setDirectorySettings] = useState(false);
  const [connectionTransferMessage, setConnectionTransferMessage] = useState('');
  const connectionTransferInput = useRef<HTMLInputElement>(null);
  const [autoExpandPaths, setAutoExpandPaths] = useState<string[]>([]);
  const [downloadedPaths, setDownloadedPaths] = useState<string[]>([]);
  const [extractedPaths, setExtractedPaths] = useState<string[]>([]);
  const pendingJump = useRef<number | null>(null);
  const [selectedFile, setSelectedFile] = useState('');
  const [doc, setDoc] = useState<Doc | null>(null);
  const docRef = useRef<Doc | null>(null);
  const captureMode = doc?.documentKind === 'pcap';
  const sqliteMode = doc?.documentKind === 'sqlite';
  const pendingEvents = useRef<ViewerEvent[]>([]);
  const [draggingLog, setDraggingLog] = useState(false);
  const dropOpening = useRef(false);
  const [reliableDbOpen, setReliableDbOpen] = useState(false);
  const opening = useRef(false);
  const [openingState, setOpeningState] = useState(false);
  const [message, setMessage] = useState('就绪');
  const [error, setError] = useState('');
  const [query, setQuery] = useState('');
  const [searchHistory, setSearchHistory] = useState(readSearchHistory);
  const searchHistoryRef = useRef(searchHistory);
  const historyTouched = useRef(false);
  async function persistSearchHistory(history: string[]) {
    historyTouched.current = true; searchHistoryRef.current = history; setSearchHistory(history);
    await api.saveSearchHistory(history);
  }
  useEffect(() => { try { localStorage.setItem(searchHistoryKey, JSON.stringify(searchHistory)); } catch { /* Search remains usable if storage is unavailable. */ } }, [searchHistory]);
  const [searchScope, setSearchScope] = useState<'current' | 'extracted' | 'remote' | 'folder'>('current');
  const [regex, setRegex] = useState(false);
  const [sensitive, setSensitive] = useState(false);
  const [rules, setRules] = useState('');
  const [extraHighlights, setExtraHighlights] = useState<string[]>([]);
  const [suppressedHighlights, setSuppressedHighlights] = useState<string[]>([]);
  const [contextMenu, setContextMenu] = useState<{ text: string; x: number; y: number } | null>(null);
  const [filter, setFilter] = useState<LogFilter | null>(null);
  const [filtering, setFiltering] = useState(false);
  const [searching, setSearching] = useState(false);
  const [results, setResults] = useState<SearchResult | null>(null);
  const resultScrollPosition = useRef({ top: 0, left: 0 });
  useLayoutEffect(() => {
    if (!results) resultScrollPosition.current = { top: 0, left: 0 };
  }, [results === null]);
  const [exporting, setExporting] = useState(false);
  const [resultContext, setResultContext] = useState({ query: '', file: '', regex: false, caseSensitive: false, partial: true });
  const searchToken = useRef('');
  const [following, setFollowing] = useState(false);
  const followingRef = useRef(false);
  const atBottomRef = useRef(true);
  const jumpSearch = useRef<{ query?: string; regex?: boolean; caseSensitive?: boolean }>({});
  const [jump, setJump] = useState<{ line: number; token: number; query?: string; regex?: boolean; caseSensitive?: boolean }>({ line: 0, token: 0 });
  const [jumpInput, setJumpInput] = useState('');
  const [selectedLine, setSelectedLine] = useState<number | null>(null);
  const [note, setNote] = useState('');
  const [color, setColor] = useState('#fbbf24');
  const [bookmarks, setBookmarks] = useState<Bookmark[]>([]);
  const [task, setTask] = useState<ViewerEvent | null>(null);
  const searchInput = useRef<HTMLInputElement>(null);
  const [bottomOpen, setBottomOpen] = useState(false);
  const [sideTab, setSideTab] = useState<'search' | 'marks'>('search');
  const go = (line: number) => setJump(previous => ({ line, token: previous.token + 1, ...jumpSearch.current }));
  const fail = (e: unknown) => setError((e instanceof Error ? e.message : String(e)).replace(/^Error invoking remote method '[^']+': (?:Error: )?/, ''));
  const run = async (work: () => Promise<unknown>) => { setError(''); try { await work(); } catch (e) { fail(e); } };

  useEffect(() => {
    if (!session.active || !settingsReady) return;
    let revision = 0;
    async function refreshNodes() {
      const token = ++revision;
      try {
        const updated = await api.settings();
        if (token === revision) { setProfiles(updated.profiles); setJumpProfiles(updated.jumpProfiles); }
      } catch (cause) { if (token === revision) fail(cause); }
    }
    void refreshNodes();
    window.addEventListener(sshNodesChanged, refreshNodes);
    return () => { revision++; window.removeEventListener(sshNodesChanged, refreshNodes); };
  }, [api, session.active, settingsReady]);

  const [configExporting, setConfigExporting] = useState(false);
  const configExportLock = useRef(false);
  async function exportConnectionConfig() {
    if (configExportLock.current) return;
    configExportLock.current = true; setConfigExporting(true); setConnectionTransferMessage('请选择配置保存位置…');
    try {
      const settings = await api.settings();
      const payload: ConnectionTransfer = {
        format: connectionTransferFormat,
        version: 1,
        exportedAt: new Date().toISOString(),
        sshProfiles: settings.profiles.map(exportProfile),
        sshJumpProfiles: settings.jumpProfiles.map(exportJump),
        directTelnetNodes: readDirectNodes().map(({ id: _id, ...node }) => node),
        webTelnetNodes: readWebNodes().map(({ id: _id, ...node }) => node),
      };
      const saved = await api.exportJsonConfig(`ssh-log-viewer-connections-${new Date().toISOString().slice(0, 10)}.json`, JSON.stringify(payload, null, 2));
      if (!saved) { setConnectionTransferMessage('已取消导出'); return; }
      setConnectionTransferMessage(`已导出 ${payload.sshProfiles.length} 个 SSH 连接、${payload.directTelnetNodes.length + payload.webTelnetNodes.length} 个 Telnet 节点`);
    } catch (error) { setConnectionTransferMessage('导出失败，请重试'); throw error; }
    finally { configExportLock.current = false; setConfigExporting(false); }
  }
  async function importConnectionConfig(file: File) {
    if (file.size > 5 * 1024 * 1024) throw new Error('导入文件不能超过 5MB');
    const transfer = parseConnectionTransfer(JSON.parse(await file.text()));
    const current = await api.settings();
    const usedProfiles = new Set(current.profiles.map(item => item.name));
    const usedJumps = new Set(current.jumpProfiles.map(item => item.name || ''));
    const jumpNames = new Map<string, string>();
    const profileNames = new Map<string, string>();
    try {
      for (const jump of transfer.sshJumpProfiles) {
        const originalName = jump.name!;
        const name = uniqueTransferName(originalName, usedJumps);
        jumpNames.set(originalName, name);
        await api.saveJumpProfile({ ...jump, name }, '');
      }
      for (const profile of transfer.sshProfiles) {
        const name = uniqueTransferName(profile.name, usedProfiles);
        profileNames.set(profile.name, name);
        const jumpName = profile.jumpName ? jumpNames.get(profile.jumpName) || (usedJumps.has(profile.jumpName) ? profile.jumpName : undefined) : undefined;
        await api.saveProfile({ ...profile, name, ...(jumpName ? { jumpName } : {}), ...(!jumpName && profile.jump ? { jump: profile.jump } : {}) }, '');
      }
    } finally { notifySshNodesChanged(); }
    // Never bind an imported Telnet node to an unrelated local account of the same name.
    for (const node of transfer.directTelnetNodes) if (node.sshProfile) node.sshProfile = profileNames.get(node.sshProfile);
    for (const node of transfer.webTelnetNodes) if (node.sshByDevice) {
      node.sshByDevice = Object.fromEntries(Object.entries(node.sshByDevice)
        .filter(([, name]) => profileNames.has(name)).map(([device, name]) => [device, profileNames.get(name)!]));
    }
    await appendTelnetNodes(transfer.directTelnetNodes, transfer.webTelnetNodes);
    setConnectionTransferMessage(`已追加导入 ${transfer.sshProfiles.length} 个 SSH 连接、${transfer.directTelnetNodes.length + transfer.webTelnetNodes.length} 个 Telnet 节点；密码和令牌未导入，请重新填写`);
  }

  function openSshEditor(draft: Profile, hint?: string) {
    const id = profiles.some(p => p.name === draft.name) ? draft.name : '';
    setSshEditor({ id, draft, hint });
  }
  async function selectProfile(name: string) {
    const token = ++profileLoadToken.current;
    setLoadingProfile(name);
    try {
      const loaded = await api.loadProfile(name);
      if (token === profileLoadToken.current) { setSelectedProfile(name); setProfile({ ...emptySsh, ...loaded }); }
    } finally {
      if (token === profileLoadToken.current) setLoadingProfile('');
    }
  }
  async function saveCurrentProfile(value: Profile, editingId: string) {
    const name = value.name.trim() || value.host.trim();
    if (!name || !value.host.trim() || !value.username.trim()) throw new Error('主机和用户名不能为空');
    const submitted = { ...value, name };
    const updated = await api.saveProfile(submitted, editingId);
    const saved = updated.find(item => item.name === name);
    const active = { ...submitted, ...saved, jump: saved?.jump ? { ...submitted.jump, ...saved.jump } : submitted.jump };
    profileLoadToken.current++;
    setLoadingProfile('');
    setProfiles(updated); setSelectedProfile(name); setProfile(active);
    if (editingId && lastSshProfile.current?.name === editingId) lastSshProfile.current = active;
    if (editingId && editingId !== name) await updateSshLinks(editingId, name);
    notifySshNodesChanged();
  }
  async function deleteCurrentProfile(id: string) {
    const updated = await api.deleteProfile(id);
    if (!updated) return false;
    profileLoadToken.current++;
    setLoadingProfile('');
    setProfiles(updated);
    if (id === selectedProfile) { setSelectedProfile(''); setProfile(emptySsh); }
    setMessage('连接配置已删除');
    await updateSshLinks(id);
    notifySshNodesChanged();
    return true;
  }
  async function saveJump(draft: JumpProfile, editingId: string) {
    const name = draft.name?.trim() || '';
    if (!name || !draft.host.trim() || !draft.username.trim()) throw new Error('跳板机名称、主机和用户名不能为空');
    const updated = await api.saveJumpProfile({ ...draft, name }, editingId);
    const metadata = updated.find(item => item.name === name);
    const saved = { ...draft, ...metadata, name };
    setJumpProfiles(updated);
    if (editingId) {
      const updateReference = (p: Profile, jump: JumpProfile) => p.jumpName === editingId
        ? { ...p, jumpName: name, jump: { ...jump, enabled: Boolean(p.jump?.enabled) } }
        : p;
      if (metadata) setProfiles(items => items.map(p => updateReference(p, metadata)));
      setProfile(p => updateReference(p, saved));
      if (lastSshProfile.current) lastSshProfile.current = updateReference(lastSshProfile.current, saved);
    }
    notifySshNodesChanged();
    return saved;
  }
  async function associateJump(target: Profile, jump: JumpProfile) {
    try {
      const current = await api.loadProfile(target.name, false);
      const sameLogin = sshEndpoint({ ...current, jump: undefined }) === sshEndpoint({ ...target, jump: undefined });
      const linked = { ...current, jumpName: jump.name, jump: { ...jump, enabled: true } };
      if (sameLogin) {
        if (!linked.rememberPassword && !linked.password) linked.password = target.password;
        linked.passphrase = target.passphrase;
      }
      if (current.jumpName !== jump.name || !current.jump?.enabled) {
        await saveCurrentProfile(linked, current.name);
      } else {
        setProfile(linked); setSelectedProfile(current.name);
        if (lastSshProfile.current?.name === current.name) lastSshProfile.current = linked;
      }
    } catch (cause) {
      const error = `跳板机已保存，未能关联到目标“${target.name}”。${String(cause)}`;
      setJumpPrompt({ target, id: jump.name!, jump, error });
      throw new Error(error);
    }
  }
  async function deleteCurrentJump(id: string) {
    const updated = await api.deleteJumpProfile(id);
    if (!updated) return false;
    const removeReference = (p: Profile) => p.jumpName === id
      ? { ...p, jumpName: undefined, jump: { ...emptyJump, enabled: Boolean(p.jump?.enabled) } }
      : p;
    setProfiles(updated.profiles); setJumpProfiles(updated.jumpProfiles);
    setProfile(removeReference);
    if (lastSshProfile.current) lastSshProfile.current = removeReference(lastSshProfile.current);
    setMessage('跳板机配置已删除');
    notifySshNodesChanged();
    return true;
  }
  const jumpLibrary = { profiles, jumpProfiles, saveJump, removeJump: connecting ? undefined : deleteCurrentJump };
  function sameWord(a: string, b: string) { return sensitive ? a === b : a.toLocaleLowerCase() === b.toLocaleLowerCase(); }
  function highlightWord(text: string) {
    setExtraHighlights(previous => previous.some(word => sameWord(word, text)) ? previous : [...previous.slice(-31), text]);
    setSuppressedHighlights(previous => previous.filter(word => !sameWord(word, text)));
    setContextMenu(null);
  }
  function unhighlightWord(text: string) {
    setExtraHighlights(previous => previous.filter(word => !sameWord(word, text)));
    setSuppressedHighlights(previous => [...previous.filter(word => !sameWord(word, text)), text]);
    setContextMenu(null);
  }
  function clearFilter() {
    if (filtering) { searchToken.current = ''; setFiltering(false); void api.cancelSearch().catch(fail); }
    setFilter(null); setContextMenu(null);
    if (doc) void run(() => api.clearFilter(doc.id));
    go(0);
  }
  function goOriginal(line: number) {
    if (filtering) { searchToken.current = ''; setFiltering(false); void api.cancelSearch().catch(fail); }
    setFilter(null);
    if (doc) void api.clearFilter(doc.id).catch(fail);
    go(line);
  }
  async function filterWord(text: string) {
    if (!doc?.ready) return;
    const token = crypto.randomUUID(); searchToken.current = token;
    setContextMenu(null); setFiltering(true); setSearching(false); setResults(null); setError('');
    setFollowing(false); followingRef.current = false;
    try {
      const response = await api.filter(doc.id, text, sensitive, token);
      if (searchToken.current !== token) return;
      setFilter(response); setSuppressedHighlights(previous => previous.filter(word => !sameWord(word, text))); go(0);
      setMessage(`筛选完成 · ${response.total.toLocaleString()} 个匹配行${response.capped ? ' · 仅展示前 100 万行' : ''}`);
    } catch (e) { if (searchToken.current === token) fail(e); }
    finally { if (searchToken.current === token) setFiltering(false); }
  }

  async function list(path: string) {
    const version = linkVersion.current;
    const response = await api.list(path);
    if (version !== linkVersion.current) return;
    const history = [response.path, ...readRemotePathHistory().filter(item => item !== response.path)].slice(0, 30);
    setRemotePathHistory(history);
    try { localStorage.setItem(remotePathHistoryKey, JSON.stringify(history)); } catch {}
    setFileSource('remote'); setDirectory(response.path); setPathInput(response.path); setEntries(response.entries); setSelectedFile(''); if (filenameFromSelection) { setFilePattern(selectionListPattern); setFilenameFromSelection(false); }
  }
  // The Telnet tab owns its SFTP handle. Never open a shell or switch terminal modes here.
  function syncTelnetFiles(target?: TerminalSeed, retry = false) {
    if (seed?.kind !== 'telnet') return;
    if (target && linkedTarget.current && !retry) return;
    const name = target && linkedProfile(target);
    if (!name && !linkedTarget.current) return;
    const version = ++linkVersion.current;
    const current = () => version === linkVersion.current;
    if (linkedTarget.current) {
      linkClosing.current = api.disconnect('telnet-files').catch(fail);
      setConnection(''); setEntries([]); setSelectedFile('');
    }
    linkedTarget.current = name ? target : undefined;
    if (!name) { setLinked(undefined); setMessage('远程文件连接已关闭'); return; }
    setFileSource('remote');
    setLinked({ label: name });
    void (async () => {
      await linkClosing.current;
      if (!current()) return;
      const profile = await api.loadProfile(name, false);
      if (!current()) return;
      const via = profile.jump?.enabled ? ' · 经 ' + (profile.jumpName || profile.jump.host) : '';
      setLinked({ label: name + ' · ' + profile.host + ':' + profile.port + via });
      if (profile.auth === 'password' && !profile.password) throw new Error('请在 SSH 设置中保存目标密码。');
      if (profile.jump?.enabled && profile.jump.auth === 'password' && !profile.jump.password) throw new Error('请在 SSH 设置中保存跳板机密码。');
      const result = await api.connect(profile, 'telnet-files');
      if (!current()) return;
      try {
        await list(defaultLogDirectory);
      } catch (cause) {
        if (!current()) return;
        try {
          if (result.home === defaultLogDirectory) throw cause;
          await list(result.home);
        } catch (error) {
          if (current()) linkClosing.current = api.disconnect('telnet-files').catch(fail);
          throw error;
        }
      }
      if (current()) {
        setConnection(result.name);
        setMessage('远程文件已连接 · ' + result.name);
      }
    })().catch(cause => {
      if (!current()) return;
      const error = cause instanceof Error ? cause.message : String(cause);
      setLinked(old => old && { ...old, error });
      setMessage('远程文件连接失败 · ' + error);
    });
  }
  async function selectLocal(file: string) {
    const result = await api.selectLocalPath(file);
    setLocalListing(result.listing); setLocalPathInput(result.listing.path); setFileSource('local');
    setSelectedFile(result.kind === 'file' ? result.path : '');
    setFilePattern(''); setFilenameFromSelection(false); setSelectionListPattern('');
    if (result.kind === 'file') { if (session.beforeConnect({ kind: 'log', path: result.path })) return; await open(() => api.openLocalFile(result.path)); }
    else { setSearchScope('folder'); setMessage(`本地文件夹 · ${result.listing.entries.filter(entry => !entry.directory).length} 个文件`); }
  }
  async function dropLocal(paths: string[]) {
    if (opening.current || dropOpening.current) return;
    if (paths.length !== 1) { setError('请每次拖入一个文件或文件夹'); return; }
    dropOpening.current = true;
    try { await selectLocal(paths[0]); }
    catch (error) { fail(error); }
    finally { dropOpening.current = false; }
  }
  const logDropRef = useNativeFileDrop<HTMLDivElement>({
    canDrop: () => session.active && !telnetPage && !opening.current && !dropOpening.current,
    onHover: setDraggingLog,
    onDrop: paths => void dropLocal(paths),
  });
  const directoryRef = useRef(directory);
  directoryRef.current = directory;
  const [uploading, setUploading] = useState(false);
  const [overwriteUpload, setOverwriteUpload] = useState(() => {
    try { return localStorage.getItem('viewer-overwrite-upload') === 'true'; }
    catch { return false; }
  });
  useEffect(() => {
    try { localStorage.setItem('viewer-overwrite-upload', String(overwriteUpload)); }
    catch { /* storage may be unavailable in restricted environments */ }
  }, [overwriteUpload]);
  const [draggingUpload, setDraggingUpload] = useState(false);
  const uploadLock = useRef(false);
  async function uploadLocalFiles(files?: string[]) {
    if (uploadLock.current) return;
    if (!connection || localMode) throw new Error('请连接 SSH 并切换到远程目录后上传');
    if (task?.state === 'running') throw new Error('请等待当前任务完成或取消后上传');
    uploadLock.current = true;
    const target = directory;
    setUploading(true);
    try {
      const result = await api.upload(target, files, overwriteUpload);
      if (!result) { setMessage('已取消选择上传文件'); return; }
      setMessage(`上传${result.cancelled ? '已取消' : '完成'} · 成功 ${result.completedFiles} 个 · 失败 ${result.failedFiles} 个`);
      if (result.errors.length) setError(result.errors.join('；'));
      // Refresh only if the user is still browsing the same remote directory.
      if (directoryRef.current === target) {
        const listing = await api.list(target);
        setEntries(current => directoryRef.current === target ? listing.entries : current);
      }
    } finally { uploadLock.current = false; setUploading(false); }
  }
  const fileListDropRef = useNativeFileDrop({
    canDrop: () => (featureEnabled.ssh || !!linked) && !localMode && !!connection && !connecting && !disconnecting && !uploadLock.current && task?.state !== 'running',
    onHover: setDraggingUpload,
    onDrop: paths => void run(() => uploadLocalFiles(paths)),
  }, fileListRef);
  async function browseLocal(path?: string) {
    const response = path ? await api.listLocal(path) : await api.chooseLocalFolder();
    if (!response) return;
    setLocalListing(response); setLocalPathInput(response.path); setFileSource('local'); setSelectedFile('');
    setFilePattern(''); setFilenameFromSelection(false); setSelectionListPattern(''); setSearchScope('folder');
    setMessage(`本地文件夹 · ${response.entries.filter(entry => !entry.directory).length} 个文件`);
  }
  async function browse(path: string) { if (localMode) await browseLocal(path); else await list(path); }
  async function refreshFiles() {
    if (localMode) {
      const response = await api.listLocal(browseDirectory);
      if (response) setLocalListing(current => current?.path === browseDirectory ? response : current);
    } else {
      const response = await api.list(browseDirectory);
      if (directoryRef.current === browseDirectory) setEntries(response.entries);
    }
  }
  function refreshDownloadedFiles() { void api.downloadedFiles().then(setDownloadedPaths).catch(fail); }
  useEffect(() => { refreshDownloadedFiles(); }, [directories.download, directories.extract]);
  function processEvent(e: ViewerEvent) {
    if (e.type === 'local-files-changed') { refreshDownloadedFiles(); return; }
    if (e.type === 'connection-progress') {
      if (seed?.kind !== 'telnet' || linkedTarget.current) setMessage(e.message || '正在连接');
      return;
    }
    if (e.type === 'task') { if (e.state !== 'running') {
      refreshDownloadedFiles();
      if (e.kind?.includes('下载')) {
        const paths = e.paths?.length ? e.paths : e.kind === '下载' && e.destination ? [e.destination] : [];
        if (paths.length) setAutoExpandPaths(paths);
      }
    } setTask(previous => previous?.id === e.id ? { ...previous, ...e } : e); return; }
    if (e.type === 'disconnected') {
      if (linkedTarget.current) {
        linkVersion.current++;
        setLinked(old => old && { ...old, error: 'SSH 连接已断开' });
        setSelectedFile('');
      }
      searchToken.current = ''; setSearching(false); setFiltering(false); setConnection(''); if (!localMode) setEntries([]); setFollowing(false); followingRef.current = false; setDoc(null); docRef.current = null; setFilter(null); setContextMenu(null); setMessage(e.message || 'SSH 连接已断开'); return; }
    if (e.type === 'connection-error') { setError(e.error || 'SSH 连接错误'); return; }
    if (['search-progress', 'batch-search-progress'].includes(e.type) && e.requestId === searchToken.current && e.result) {
      const update = e.result;
      setResults(previous => ({ ...previous, ...update, matches: [...(previous?.matches || []), ...update.matches].slice(0, 10000) }));
    }
    if (e.type === 'batch-search-progress' && e.requestId === searchToken.current) { setMessage(`${e.source === 'local' ? '本地搜索' : '远程搜索'} ${e.fileIndex}/${e.files} · ${e.file} · ${size(e.bytes)}`); return; }
    if (e.id !== docRef.current?.id) return;
    if (e.type === 'ready') {
      const wasReady = docRef.current!.ready;
      const updated = { ...docRef.current!, ...e, ready: true } as Doc;
      docRef.current = updated; setDoc(updated);
      setMessage(updated.documentKind === 'pcap' ? `抓包就绪 · ${updated.packetCount?.toLocaleString() ?? 0} 个包 · ${size(updated.size)}` : `全文就绪 · ${updated.lines.toLocaleString()} 行 · ${size(updated.size)}`);
      if (!updated.documentKind && (!wasReady || pendingJump.current !== null || (followingRef.current && atBottomRef.current))) go(pendingJump.current ?? (wasReady ? updated.lines : 0));
      pendingJump.current = null;
    } else if (e.type === 'cache-progress') setMessage(`缓存日志 ${size(e.bytes)} / ${size(e.size)}`);
    else if (e.type === 'index-progress') setMessage(`建立行索引 ${size(e.bytes)} / ${size(e.size)}`);
    else if (e.type === 'search-progress' && e.requestId === searchToken.current) setMessage(`搜索中 · ${size(e.bytes)} / ${size(e.size)} · ${e.count} 条匹配`);
    else if (e.type === 'filter-progress' && e.requestId === searchToken.current) setMessage(`筛选中 · ${size(e.bytes)} / ${size(e.size)} · ${e.count} 个匹配行`);
    else if (e.type === 'document-error') { setError(e.error || '读取失败'); setFollowing(false); followingRef.current = false; }
    else if (e.type === 'rotated') { setFollowing(false); followingRef.current = false; setError('检测到日志截断或替换，请重新打开文件'); }
  }
  useEffect(() => {
    if (!api) return;
    api.settings().then(async s => { if (session.id === 'default') { restoreTheme(resolveTheme(s.theme)); restoreSerial(s.serialEnabled !== false); } setFeatureEnabled({ ssh: s.sshEnabled !== false, telnet: s.telnetEnabled !== false }); if (!historyTouched.current) { if (s.searchHistory !== undefined) { searchHistoryRef.current = s.searchHistory; setSearchHistory(s.searchHistory); } else if (searchHistoryRef.current.length) await api.saveSearchHistory(searchHistoryRef.current); } if (s.version !== __APP_VERSION__) setError('界面与后台版本不一致，请关闭旧窗口并重新启动工具'); setDirectories(s.directories); setFont(s.logFont || defaultLogFont); setProfiles(s.profiles); setJumpProfiles(s.jumpProfiles); if (s.localPaths?.length) { setExtractedPaths(s.localPaths); setSearchScope('extracted'); } const name = s.profiles.find(p => p.name === s.selectedProfile)?.name || s.profiles[0]?.name; if (seed?.kind !== 'ssh') { if (name) await selectProfile(name); else if (s.selectedJump) {
        const jump = await api.loadJumpProfile(s.selectedJump, false);
        setProfile(p => ({ ...p, jumpName: s.selectedJump, jump: { ...emptyJump, ...jump, enabled: false } }));
      } } setSettingsReady(true); }).catch(fail);
    return api.onEvent(e => {
      if (opening.current && ['ready', 'document-error', 'cache-progress', 'index-progress'].includes(e.type)) pendingEvents.current.push(e);
      else processEvent(e);
    });
  }, []);
  useEffect(() => {
    if (!contextMenu) return;
    const dismiss = (e: Event) => { if (!(e.target instanceof Element) || !e.target.closest('.text-context-menu')) setContextMenu(null); };
    const key = (e: KeyboardEvent) => { if (e.key === 'Escape') setContextMenu(null); };
    document.addEventListener('pointerdown', dismiss); document.addEventListener('scroll', dismiss, true); document.addEventListener('keydown', key);
    return () => { document.removeEventListener('pointerdown', dismiss); document.removeEventListener('scroll', dismiss, true); document.removeEventListener('keydown', key); };
  }, [contextMenu]);
  async function openLogFile(file: string, source: LogSource, line?: number, keepResults = false, scope?: 'current' | 'extracted' | 'remote' | 'folder', sourceSession = session.id) {
    if (session.beforeConnect({ kind: 'log', path: file, source, sourceSession, line })) return;
    const opened = await open(() => {
      if (source === 'remote') return api.openRemoteFromSession(file, sourceSession);
      if (source === 'local') return api.openLocalFile(file);
      return api.openExtracted(file, sourceSession);
    }, line, keepResults, source === 'downloaded' ? 'extracted' : scope);
    if (opened && source === 'downloaded') setExtractedPaths([file]);
  }
  function openListedFile(file: string) { return openLogFile(file, localMode ? 'local' : 'remote'); }
  async function open(work: () => Promise<Doc | null>, line?: number, keepResults = false, scope?: 'current' | 'extracted' | 'remote' | 'folder') {
    setTelnetPage(false);
    if (opening.current) return;
    opening.current = true; setOpeningState(true); pendingEvents.current = [];
    setError('');
    try {
      const result = await work();
      if (!result) return;
      setSearchScope(scope || (result.remote && activePattern ? 'remote' : 'current'));
      docRef.current = result; setDoc(result); if (result && !result.remote) session.title(result.name.replace(/\\/g, '/').split('/').pop() || result.name); setBookmarks(result.bookmarks || []); if (!keepResults) setResults(null); pendingJump.current = line ?? null;
      if (!keepResults) { searchToken.current = ''; setSearching(false); setFiltering(false); }
      setFilter(null); setContextMenu(null); setSelectedLine(null); setFollowing(false); followingRef.current = false;
      go(result.ready ? line ?? 0 : 0);
      setMessage(result.documentKind === 'pcap' ? '正在后台解析抓包文件…' : '预览日志开头 · 后台缓存全文');
      for (const e of pendingEvents.current) processEvent(e);
      return result;
    } catch (e) { setDoc(null); docRef.current = null; setFollowing(false); followingRef.current = false; fail(e); }
    finally { opening.current = false; setOpeningState(false); pendingEvents.current = []; }
  }
  useEffect(() => {
    if (!settingsReady || !seed || autoStarted.current === seed || openingState) return;
    autoStarted.current = seed;
    if (seed.kind === 'ssh') connectButton.current?.click();
    else if (seed.kind === 'log') {
      if (seed.source === 'remote') {
        setFileSource('remote');
        const current = docRef.current;
        if (current?.remote && current.name === seed.path) {
          if (seed.line !== undefined) {
            if (current.ready) goOriginal(seed.line);
            else pendingJump.current = seed.line;
          }
          return;
        }
        void open(() => api.openRemoteFromSession(seed.path, seed.sourceSession!), seed.line);
      } else {
        void run(() => seed.source ? openLogFile(seed.path, seed.source, seed.line, false, undefined, seed.sourceSession) : selectLocal(seed.path));
      }
    }
  }, [settingsReady, seed, openingState]);
  async function search(text = query, useRegex = regex) {
    text = text.trim();
    if (captureMode || !text || opening.current || (searchScope === 'folder' && (!localListing || !!patternError)) || (searchScope === 'current' && !doc?.ready) || (searchScope === 'extracted' && !extractedPaths.length) || (searchScope === 'remote' && (!connection || !activePattern))) return;
    setBottomOpen(true);
    if (searching || filtering) {
      searchToken.current = '';
      setSearching(false); setFiltering(false);
      await api.cancelSearch();
      if (doc && filter) await api.clearFilter(doc.id);
      setFilter(null);
    }
    setResultContext({ query: text, file: doc?.name || '', regex: useRegex, caseSensitive: sensitive, partial: true });
    if (!useRegex) {
      const terms = text.split('*').map(part => part.trim()).filter(Boolean).slice(0, 32);
      if (terms.length) setSuppressedHighlights(previous => previous.filter(word => !terms.some(term => sameWord(term, word))));
    }
    const token = crypto.randomUUID(); searchToken.current = token; setSearching(true); setFiltering(false); setResults(null); setSideTab('search'); setError('');
    try {
      if (text.length > 2048) throw new Error('搜索内容不得超过 2048 字符');
      if (useRegex) new RegExp(text, sensitive ? '' : 'i');
      if (text.trim()) await persistSearchHistory([text, ...searchHistoryRef.current.filter(item => item !== text)].slice(0, 30));
      if (searchToken.current !== token) return;
      const response = searchScope === 'folder' ? await api.searchLocalFiles(localListing!.path, activePattern, text, { regex: useRegex, caseSensitive: sensitive }, token) : searchScope === 'extracted' ? await api.searchExtracted(extractedPaths, text, { regex: useRegex, caseSensitive: sensitive }, token) : searchScope === 'remote' ? await api.searchFiles(directory, activePattern, text, { regex: useRegex, caseSensitive: sensitive }, token) : await api.search(doc!.id, text, { regex: useRegex, caseSensitive: sensitive }, token);
      if (searchToken.current !== token) return;
      setResultContext(previous => ({ ...previous, partial: false }));
      if (response.source === 'local') { if (response.paths) setExtractedPaths(response.paths); setSearchScope(searchScope === 'folder' ? 'folder' : 'extracted'); } setResults(response); setMessage(`搜索完成 · ${response.count.toLocaleString()} 条匹配${response.files !== undefined ? ` · ${response.searchedFiles}/${response.files} 个文件` : ''}`); if (response.errors?.length) setError(response.errors.join('；'));
    } catch (e) { if (searchToken.current === token) fail(e); }
    finally { if (searchToken.current === token) { searchToken.current = ''; setSearching(false); } }
  }
  useEffect(() => {
    const find = (event: KeyboardEvent) => {
      if (!session.active) return;
      if ((captureMode || sqliteMode) && !telnetPage) {
        if ((event.ctrlKey || event.metaKey) && !event.altKey && event.key.toLowerCase() === 'f') { event.preventDefault(); document.querySelector<HTMLInputElement>(`.session-workspace:not([style*="display: none"]) ${captureMode ? '.capture-toolbar' : '.sqlite-search'} input`)?.focus(); }
        return;
      }
      if (event.defaultPrevented) return;
      if (event.key === 'Escape' && (searching || filtering)) { event.preventDefault(); void cancelSearch(); return; }
      if (!(event.ctrlKey || event.metaKey) || event.altKey || event.key.toLowerCase() !== 'f' || event.isComposing) return;
      event.preventDefault(); setContextMenu(null);
      const selection = window.getSelection();
      const anchor = selection?.anchorNode instanceof Element ? selection.anchorNode : selection?.anchorNode?.parentElement;
      const focus = selection?.focusNode instanceof Element ? selection.focusNode : selection?.focusNode?.parentElement;
      const selected = anchor?.closest('.log-viewport') && focus?.closest('.log-viewport') ? selection?.toString() || '' : '';
      searchInput.current?.focus();
      if (selected) {
        setQuery(selected); setRegex(false); setSuppressedHighlights(previous => previous.filter(word => !sameWord(word, selected)));
        void search(selected, false);
      } else searchInput.current?.select();
    };
    document.addEventListener('keydown', find);
    return () => document.removeEventListener('keydown', find);
  });
  async function cancelSearch() { const wasFiltering = filtering; searchToken.current = ''; setSearching(false); setFiltering(false); await api.cancelSearch(); if (doc && !filter) await api.clearFilter(doc.id); setMessage(wasFiltering ? '筛选已取消' : '搜索已取消'); }
  async function saveMark() {
    if (!doc || selectedLine === null) return;
    const updated = [...bookmarks.filter(b => b.line !== selectedLine), { line: selectedLine, note: note || '书签', color }].sort((a, b) => a.line - b.line);
    await api.saveBookmarks(doc.bookmarkKey, updated); setBookmarks(updated); setSideTab('marks'); setBottomOpen(true); setNote('');
  }
    async function extract(file?: string) {
    await run(async () => {
      const result = await api.extract(file, Boolean(file && localMode));
      if (!result) return;
      setExtractedPaths(result.paths);
      if (result.openPath) await openLogFile(result.openPath!, 'extracted', undefined, false, 'extracted');
      else setMessage('解压完成 · 归档内没有文件');
    });
  }
  async function extractLocalMatches() {
    await run(async () => {
      const result = await api.extractLocalMatches(browseDirectory, activePattern);
      setExtractedPaths(result.paths);
      if (result.paths.length) setSearchScope('extracted');
      if (result.openPath) await openLogFile(result.openPath!, 'extracted', undefined, false, 'extracted');
      setMessage(`本地批量解压${result.cancelled ? '已取消' : '完成'} · 成功 ${result.completedFiles} 个 · 失败 ${result.failedFiles} 个`);
      if (result.errors.length) setError(result.errors.join('；'));
    });
  }
  async function transferMatches(unpack: boolean) {
    await run(async () => {
      const result = await api.batchTransfer(directory, activePattern, unpack);
      setExtractedPaths(result.paths); if (result.paths.length) setSearchScope('extracted');
      if (result.errors.length) setError(result.errors.join('；'));
      if (result.openPath) await openLogFile(result.openPath!, 'extracted', undefined, false, 'extracted');
      setMessage(`批量处理${result.cancelled ? '已取消' : '完成'} · 成功 ${result.completedFiles} 个 · 失败 ${result.failedFiles} 个`);
      if (result.errors.length) setError(result.errors.join('；'));
    });
  }
  async function exportResults() {
    if (!results?.matches.length || exporting) return;
    const snapshot = { ...results, matches: [...results.matches], ...resultContext };
    setExporting(true);
    try {
      const exported = await api.exportSearchResults(snapshot);
      if (exported) setMessage(`已导出 ${exported.count} 条搜索结果 · ${exported.path}`);
    } catch (error) { fail(error); }
    finally { setExporting(false); }
  }
  function highlightSearchTerms() {
    if (regex || !query) return;
    const terms = query.split('*').map(part => part.trim()).filter(Boolean).slice(0, 32);
    if (!terms.length) return;
    setSuppressedHighlights(previous => previous.filter(word => !terms.some(term => sameWord(term, word))));
  }
  async function navigateResult(direction: number) {
    if (!results?.matches.length || openingState) return;
    const index = ((resultIndex < 0 ? (direction > 0 ? -1 : 0) : resultIndex) + direction + results.matches.length) % results.matches.length;
    setResultIndex(index);
    await jumpResult(results.matches[index]);
  }
  useEffect(() => { setResultIndex(-1); }, [query, searchScope]);
  useEffect(() => {
    const handler = (e: KeyboardEvent) => { if (!session.active) return;
      if (captureMode || (e.target as HTMLElement)?.closest('.telnet-page') || directorySettings || fontSettings || reliableDbOpen || e.repeat) return;
      const key = [e.ctrlKey ? 'Ctrl' : '', e.metaKey ? 'Meta' : '', e.altKey ? 'Alt' : '', e.shiftKey ? 'Shift' : '', e.key.length === 1 ? e.key.toUpperCase() : e.key].filter(Boolean).join('+');
      if (key === shortcuts.next || key === shortcuts.previous) {
        e.preventDefault(); void navigateResult(key === shortcuts.next ? 1 : -1);
      }
    };
    document.addEventListener('keydown', handler);
    return () => document.removeEventListener('keydown', handler);
  });
  async function jumpResult(match: Match) {
    jumpSearch.current = { query: resultContext.query, regex: resultContext.regex, caseSensitive: resultContext.caseSensitive };
    setTelnetPage(false);
    setFollowing(false); followingRef.current = false;
    if (doc) void api.follow(false).catch(fail);
    highlightSearchTerms();
    if (match.file && (doc?.name !== match.file || Boolean(doc.remote) !== (match.source !== 'local'))) await openLogFile(match.file!, match.source === 'local' ? 'extracted' : 'remote', match.line, true, match.source === 'local' ? searchScope === 'folder' ? 'folder' : 'extracted' : 'remote');
    else goOriginal(match.line);
  }
  function applyDateWildcard() {
    const source = filePattern || selectedFile.split('/').pop() || '';
    const match = source.match(/(\d{4})[._-](\d{2})[._-](\d{2})/);
    if (!match) { setError('未识别到日期，请输入包含 YYYY-MM-DD、YYYY.MM.DD 或 YYYY_MM_DD 的文件名'); return; }
    const date = `${match[1]}-${match[2]}-${match[3]}`;
    const prefix = source.slice(0, match.index || 0);
    setFilePattern(`${prefix}${date}.*`); setFilenameFromSelection(false); setSelectionListPattern(''); setSelectedFile('');
    setSearchScope(localMode ? 'folder' : connection ? 'remote' : 'current'); setError('');
  }
  const { visibleEntries, patternError, matchedFileCount, matchedArchiveCount } = useMemo(() => {
    let visibleEntries = browseEntries;
    let patternError = '';
    if (activePattern) {
      try {
        const matcher = filenamePattern(activePattern);
        visibleEntries = browseEntries.filter(entry => entry.directory || matcher.test(entry.name));
      } catch (error) { patternError = error instanceof Error ? error.message : String(error); }
    }
    let matchedFileCount = 0, matchedArchiveCount = 0;
    for (const entry of visibleEntries) {
      if (entry.directory) continue;
      matchedFileCount++;
      if (/\.(gz|zip|tgz|tar)$/i.test(entry.name)) matchedArchiveCount++;
    }
    return { visibleEntries, patternError, matchedFileCount, matchedArchiveCount };
  }, [browseEntries, activePattern]);
  async function connectSsh(target: Profile) {
    if (sshConnectLock.current || disconnecting || !featureEnabled.ssh) return;
    if (!target.host.trim() || !target.username.trim() || (target.auth === 'password' && !target.password && !target.hasPassword) || (target.auth === 'key' && !target.keyPath)) {
      openSshEditor(target, '请补全目标服务器的主机、用户名和认证信息，再连接。');
      return;
    }
    if (target.jump?.enabled && (target.jump.auth === 'password' || !target.jump.auth) && !target.jump.password && !target.jump.hasPassword) {
      setJumpPrompt({ target, id: target.jumpName || '', jump: { ...emptyJump, ...target.jump } });
      return;
    }
    if (session.beforeConnect({ kind: 'ssh', profile: target })) return;
    session.title(`SSH · ${target.name || target.host}`);
    lastSshProfile.current = target;
    sshConnectLock.current = true;
    setConnecting(true); searchToken.current = ''; setFiltering(false); setSearching(false);
    setFilter(null); setContextMenu(null); setDoc(null); docRef.current = null; setConnection('');
    try {
      const c = await api.connect(target);
      setConnection(c.name);
      setProfile(p => ({ ...p, password: p.rememberPassword ? p.password : '', passphrase: '', jump: p.jump ? { ...p.jump, password: p.jump.rememberPassword ? p.jump.password : '', passphrase: '' } : undefined }));
      await showTerminal('ssh');
      await list(defaultLogDirectory);
    } finally { sshConnectLock.current = false; setConnecting(false); }
  }
  const selectedEntry = useMemo(() => selectedFile ? browseEntries.find(entry => join(browseDirectory, entry.name) === selectedFile) : undefined, [browseEntries, browseDirectory, selectedFile]);
  const canExtractSelection = Boolean(selectedEntry && !selectedEntry.directory && /\.(gz|zip|tgz|tar)$/i.test(selectedEntry.name));
  const leftPanelId = slotId(session.id, 'left-panel');
  const rightPanelId = slotId(session.id, 'downloads-panel');
  const hasLeftPanel = featureEnabled.ssh || featureEnabled.telnet || serialEnabled || Boolean(localListing);
  const fileBrowser = (featureEnabled.ssh || linked || localListing) ? <section className="file-browser" aria-label={localMode ? '本地文件' : '远程文件'}><div className="panel-title files-title">{localMode ? '本地文件' : '远程文件'} <div className="file-source-controls"><select aria-label="文件来源" value={fileSource} onChange={e => { const source = e.target.value as 'remote' | 'local'; setFileSource(source); setSelectedFile(''); setFilePattern(''); setFilenameFromSelection(false); setSelectionListPattern(''); setSearchScope(source === 'local' ? 'folder' : 'current'); }}><option value="remote">远程</option><option value="local" disabled={!localListing}>本地</option></select><button aria-label="刷新文件列表" disabled={!canBrowse} onClick={() => void run(refreshFiles)}>↻</button></div></div>
        {linked && !localMode && <div className="linked-files" role="status">
          <div className="linked-target">SFTP · {linked.label}</div>
          {linked.error ? <>
            <span className="linked-failure">{linked.error} · Telnet 仍可使用。</span>
            <div className="inline">
              <button className="primary" onClick={() => syncTelnetFiles(linkedTarget.current, true)}>重试</button>
              <button onClick={() => linkEditor.current?.()}>更改关联</button>
            </div>
          </> : <span className={connection ? 'linked-ready' : ''}>{connection ? '已连接' : '正在连接 SFTP…'}</span>}
        </div>}
        <form className="path-bar" onSubmit={e => { e.preventDefault(); setPathSuggestionsOpen(false); void run(() => browse(localMode ? localPathInput : pathInput)); }}>
          <div className="path-input-combo" onBlur={e => { if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setPathSuggestionsOpen(false); }} onKeyDown={e => { if (e.key === 'Escape') { e.preventDefault(); setPathSuggestionsOpen(false); } }}>
            <input autoComplete="off" aria-label={localMode ? '本地路径' : '远程路径'} aria-expanded={!localMode && pathSuggestionsOpen} aria-controls={!localMode ? slotId(session.id, 'path-suggestions') : undefined}
              onFocus={() => { if (!localMode) { setRemotePathHistory(readRemotePathHistory()); setRemotePathFavorites(readRemotePathFavorites()); setPathSuggestionsOpen(true); } }}
              onClick={() => { if (!localMode) setPathSuggestionsOpen(true); }}
              onKeyDown={e => { if (!localMode && e.key === 'ArrowDown') { e.preventDefault(); setPathSuggestionsOpen(true); const container = e.currentTarget.parentElement; requestAnimationFrame(() => container?.querySelector<HTMLButtonElement>('.path-suggestions button')?.focus()); } }}
              value={localMode ? localPathInput : pathInput} onChange={e => { if (localMode) setLocalPathInput(e.target.value); else { setPathInput(e.target.value); setPathSuggestionsOpen(true); } }} />
            {!localMode && pathSuggestionsOpen && <div className="path-suggestions" id={slotId(session.id, 'path-suggestions')} aria-label="常用远程位置">
              <small>收藏路径</small>
              {remotePathFavorites.length ? remotePathFavorites.map(path => <button type="button" key={path} title={path} onClick={() => { setPathInput(path); setPathSuggestionsOpen(false); if (connection) void run(() => list(path)); }}>★ {path}</button>) : <p>暂无收藏，点击 ☆ 添加</p>}
              {remotePathHistory.some(path => !remotePathFavorites.includes(path)) && <><small>最近访问</small>{remotePathHistory.filter(path => !remotePathFavorites.includes(path)).map(path => <button type="button" key={path} title={path} onClick={() => { setPathInput(path); setPathSuggestionsOpen(false); if (connection) void run(() => list(path)); }}>{path}</button>)}</>}
            </div>}
          </div>
          {!localMode && <button type="button" className="favorite-path-toggle" aria-label={remotePathFavorites.includes(pathInput.trim()) ? '取消收藏远程位置' : '收藏远程位置'} title={remotePathFavorites.includes(pathInput.trim()) ? '取消收藏此位置' : '收藏此位置'} aria-pressed={remotePathFavorites.includes(pathInput.trim())} disabled={!pathInput.trim() || pathInput.trim().length > 4096} onClick={toggleRemotePathFavorite}>{remotePathFavorites.includes(pathInput.trim()) ? '★' : '☆'}</button>}
          <button disabled={!canBrowse}>前往</button>
        </form>
        <div className="file-pattern"><input aria-label="文件名匹配" title={filenameFromSelection ? `${filePattern}（按 Enter 应用匹配）` : filePattern} onKeyDown={e => { if (e.key === 'Enter') { setFilenameFromSelection(false); setSelectionListPattern(''); setSearchScope(localMode ? 'folder' : (doc && !doc.remote) || searchScope === 'extracted' ? extractedPaths.length ? 'extracted' : 'current' : filePattern ? 'remote' : 'current'); } }} placeholder="文件名匹配：signal.2026-10-12.*" value={filePattern} onChange={e => { setSelectionListPattern(''); setFilenameFromSelection(false); setFilePattern(e.target.value); setSearchScope(localMode ? 'folder' : (doc && !doc.remote) || searchScope === 'extracted' ? extractedPaths.length ? 'extracted' : 'current' : e.target.value ? 'remote' : 'current'); setSelectedFile(''); }} /><button type="button" title="识别日期并匹配该日期的所有文件" onClick={applyDateWildcard}>日期*</button>{filePattern && <button title="清除文件名匹配" onClick={() => { setSelectionListPattern(''); setFilenameFromSelection(false); setFilePattern(''); setSearchScope(localMode ? 'folder' : 'current'); }}>×</button>}</div>
        {activePattern && <small className="pattern-hint">{patternError || `匹配 ${matchedFileCount} 个文件 · 搜索覆盖匹配日志及 .gz · 支持日期/关键词片段`}</small>}
        {localMode && canBrowse && <div className="batch-actions"><button disabled={!!patternError || !matchedArchiveCount || task?.state === 'running'} onClick={() => void extractLocalMatches()}>解压匹配文件（{matchedArchiveCount}）</button></div>}
        {!localMode && activePattern && <div className="batch-actions"><button disabled={!connection || !!patternError || !matchedFileCount || task?.state === 'running'} onClick={() => void transferMatches(false)}>全部下载</button><button disabled={!connection || !!patternError || !matchedFileCount || task?.state === 'running'} onClick={() => void transferMatches(true)}>全部下载并解压</button></div>}
        <div ref={fileListDropRef} className={`file-list upload-drop-zone${draggingUpload ? ' dragging' : ''}`} aria-label="文件列表上传区域"
          onScroll={event => { if (event.currentTarget.clientHeight) fileListScrollTop.current = event.currentTarget.scrollTop; }}>
          {draggingUpload && <div className="upload-drop-hint">松开以上传到<br /><strong>{directory}</strong></div>}
          {canBrowse && <button className="file-entry" disabled={localMode && browseDirectory === localListing?.root} onClick={() => void run(() => browse(join(browseDirectory, '..')))}>↰ 上级目录</button>}
          <FileEntryRows entries={visibleEntries} directory={browseDirectory} selected={selectedFile}
            onSelect={(entry, path) => {
              setSelectedFile(path);
              if (!entry.directory) { setSelectionListPattern(activePattern); setFilePattern(entry.name); setFilenameFromSelection(true); }
            }}
            onOpen={(entry, path) => entry.directory ? void run(() => browse(path)) : void openListedFile(path)} />
          {!canBrowse && (!linked || localMode) && <p className="empty-inline">{localMode ? '请打开本地文件夹' : '连接后浏览远程目录'}</p>}{canBrowse && !visibleEntries.length && <p className="empty-inline">没有匹配的文件</p>}</div>
        {task && <div className="task-card"><strong>{task.kind} · {task.state === 'running' ? '进行中' : task.state === 'done' ? '完成' : task.state === 'cancelled' ? '已取消' : '失败'}</strong>{task.files !== undefined && <small>{task.fileIndex ? `${task.fileIndex}/${task.files} · ${task.phase || ''} · ${task.file || ''}` : `共 ${task.files} 个文件`} · 成功 {task.completedFiles || 0} · 失败 {task.failedFiles || 0}</small>}{task.currentBytes !== undefined && task.state === 'running' && <small>当前文件 {size(task.currentBytes)}{task.currentSize ? ` / ${size(task.currentSize)}` : ''}</small>}<span>{size(task.bytes)}{task.size ? ` / ${size(task.size)}` : ''}</span>{task.origin && <small title={task.origin}>来源：{task.origin}</small>}{task.destination && <small>{task.destination}</small>}{task.error && <small>{task.error}</small>}{task.state !== 'running' && task.kind !== '上传' && extractedPaths.length > 0 && <select aria-label={task.kind?.includes('解压') ? '打开解压文件' : '打开已下载文件'} value="" onChange={e => e.target.value && void openLogFile(e.target.value, 'extracted', undefined, false, 'extracted')}><option value="">打开已下载/解压文件…</option>{extractedPaths.map(file => <option key={file} value={file}>{file.split('/').pop()}</option>)}</select>}{task.state === 'running' && <button onClick={() => void run(() => api.cancelTask(task.id!))}>取消任务</button>}</div>}
        <div className="file-actions"><button title="选择本地文件上传到当前远程目录，也可拖入整个文件夹" disabled={localMode || !connection || uploading || task?.state === 'running'} onClick={() => void run(() => uploadLocalFiles())}>{uploading ? '上传中…' : '上传'}</button><button disabled={!selectedFile || openingState} onClick={() => void openListedFile(selectedFile)}>查看</button><button disabled={localMode || !selectedFile} onClick={() => void run(async () => { const result = await api.download(selectedFile) as { destination: string } | null; if (result) { setExtractedPaths([result.destination]); setSearchScope('extracted'); } })}>下载</button><button disabled={task?.state === 'running' || (localMode && !selectedFile ? !!patternError || !matchedArchiveCount : !canExtractSelection)} title={localMode && !selectedFile ? '解压当前列表中所有匹配的压缩文件' : '解压选中的压缩文件'} onClick={() => void (localMode && !selectedFile ? extractLocalMatches() : extract(selectedFile))}>{localMode && !selectedFile ? '解压匹配' : '解压'}</button></div>
        </section> : null;

  if (!api) return <div className="browser-warning">请通过桌面程序启动。<code>npm run build && npm start</code></div>;

  return <div className="app" style={{ '--log-font-family': logFontFamily(font.family), '--log-font-size': `${font.size}px`, '--log-line-height': `${logLineHeight(font.size)}px`, '--result-line-height': `${resultLineHeight(font.size)}px` } as React.CSSProperties}>
    <header className="header">
      <div className="brand">
        <span className="brand-icon" aria-hidden="true">&gt;_</span>
        <strong>Log Viewer</strong>
        <small>v{__APP_VERSION__}</small>
      </div>
      {session.tabBar}
      <div className="header-actions">
        <button disabled={openingState} onClick={() => void run(async () => { const file = await window.viewer.chooseCapture(); if (file) await openLogFile(file, 'local'); })}>抓包查看</button>
        <button onClick={() => setReliableDbOpen(true)}>可靠传输 DB</button>
        <UpdateControl settingsOpen={directorySettings} />
        <button onClick={() => setDirectorySettings(true)}>设置</button>
      </div>
    </header>
    {reliableDbOpen && <ReliableDbViewer onClose={() => setReliableDbOpen(false)} />}
    <div className={`workspace${session.leftCollapsed ? ' left-collapsed' : ''}${session.rightCollapsed ? ' right-collapsed' : ''}`}>
      <aside id={leftPanelId} className="left-panel" aria-label="连接与文件" hidden={!hasLeftPanel}>
        {(featureEnabled.ssh || featureEnabled.telnet || serialEnabled) && <section className="connections-panel" aria-label="连接">
        {featureEnabled.ssh && <div className="ssh-connection"><div className="panel-title ssh-panel-title">SSH <span id={slotId(session.id, "ssh-status-slot")} /></div>
        <select aria-label="已保存连接" disabled={!featureEnabled.ssh || connecting} value={loadingProfile || selectedProfile} onChange={e => {
          const name = e.target.value;
          void run(() => selectProfile(name));
        }}>
          <option value="" disabled>{profiles.length ? '选择 SSH 连接…' : '暂无节点，请点设置'}</option>
          {selectedProfile && !profiles.some(p => p.name === selectedProfile) && <option value={selectedProfile} disabled>当前会话 · {selectedProfile}</option>}
          {[false, true].map(viaJump => {
            const group = profiles.filter(p => !!p.jump?.enabled === viaJump);
            return group.length > 0 && <optgroup key={String(viaJump)} label={viaJump ? '跳板连接' : '直连'}>
              {group.map(p => <option key={p.name} value={p.name}>{p.jump?.enabled ? '【跳板连接】' : '【直连】'}{p.name} · {p.username}@{p.host}:{p.port}{p.jump?.enabled ? ` · 经 ${p.jumpName || p.jump.name || p.jump.host}` : ''}</option>)}
            </optgroup>;
          })}
        </select>
        <div className="connection-actions"><button ref={connectButton} className="primary" disabled={!featureEnabled.ssh || !!loadingProfile || connecting || disconnecting || (!selectedProfile && !profile.host.trim())} onClick={() => void run(() => connectSsh(profile))}>{connecting ? '连接中…' : '连接'}</button>{connecting && <button onClick={() => void run(() => api.disconnect())}>取消连接</button>}{connection && !linked && <button disabled={disconnecting} onClick={() => void run(async () => { setDisconnecting(true); try { await api.disconnect(); } finally { setConnection(''); setDoc(null); docRef.current = null; setEntries([]); setDisconnecting(false); } })}>{disconnecting ? '断开中…' : '断开'}</button>}<button className="connection-settings-toggle" aria-haspopup="dialog" disabled={connecting || !!loadingProfile} onClick={() => openSshEditor(profile)}>⚙ 设置</button></div>
        </div>}
        <div id={slotId(session.id, "telnet-connection-slot")} className={featureEnabled.ssh ? undefined : 'standalone-telnet'} />
        <div id={slotId(session.id, "serial-connection-slot")} className={featureEnabled.ssh || featureEnabled.telnet ? undefined : 'standalone-telnet'} />
        </section>}
        {session.id === session.fileBrowserTab && !localMode && <div ref={session.setFileBrowserHost} style={{ display: 'contents' }} />}
        {(session.id === session.fileBrowserTab && !localMode && session.fileBrowserOwner) || (session.id === session.fileBrowserOwner && session.fileBrowserHost) ? null : fileBrowser}
        {session.id === session.fileBrowserOwner && session.fileBrowserHost && createPortal(fileBrowser, session.fileBrowserHost)}
      </aside>
      {hasLeftPanel && <SidebarDivider side="left" panelId={leftPanelId} collapsed={session.leftCollapsed} onToggle={session.toggleLeft} />}
      <main className={'main-panel unified-terminal ' + (telnetPage ? 'show-telnet' : 'show-log')}>
        <div className="log-view-section">
        {!captureMode && !sqliteMode && <section className="search-tools" aria-label="全文搜索">
          <form className="search-bar" onSubmit={e => { e.preventDefault(); void search((e.currentTarget.elements.namedItem('search-query') as HTMLInputElement)?.value ?? query, regex); }}><span className="search-icon" aria-hidden="true" /><SearchHistoryInput inputRef={searchInput} query={query} onChange={setQuery} history={searchHistory} onClear={() => void persistSearchHistory([]).catch(fail)} /><label title="区分大小写"><input type="checkbox" aria-label="区分大小写" checked={sensitive} onChange={e => setSensitive(e.target.checked)} />Aa</label><label><input type="checkbox" checked={regex} onChange={e => setRegex(e.target.checked)} />正则</label><button className="primary" disabled={(searchScope === 'folder' && (!localListing || !!patternError)) || (searchScope === 'current' && !doc?.ready) || (searchScope === 'extracted' && !extractedPaths.length) || (searchScope === 'remote' && (!activePattern || !connection || !!patternError || !matchedFileCount)) || openingState || !query || searching || filtering}>搜索全文</button>{(searching || filtering) && <button type="button" onClick={() => void cancelSearch()}>取消</button>}</form>
          <div className="search-scope"><label title={searchScope === 'folder' ? '搜索本地当前目录的匹配文件，支持普通日志和 .gz；不包含子目录' : searchScope === 'extracted' ? '直接搜索已下载或解压的本地文件，不重新下载' : searchScope === 'remote' ? '优先使用该连接已下载的匹配文件；无本地副本时读取远程' : '仅搜索当前打开的日志'}>搜索范围<select aria-label="搜索范围" value={searchScope} onChange={e => { setSearchScope(e.target.value as 'current' | 'extracted' | 'remote' | 'folder'); }}><option value="current">当前打开文件{doc && !doc.remote ? '（本地）' : ''}</option><option value="extracted" disabled={!extractedPaths.length}>已下载/解压文件（本地 {extractedPaths.length} 个）</option><option value="folder" disabled={!localListing || !localMode}>本地文件夹（当前目录匹配文件）</option><option value="remote" disabled={localMode || !connection || !activePattern}>匹配文件（优先本地）</option></select></label><label className="scope-highlight">高亮<input value={rules} onChange={e => { setRules(e.target.value); setSuppressedHighlights([]); }} placeholder="多个关键词用逗号分隔" /></label>{extraHighlights.length > 0 && <button type="button" className="clear-extra-highlights" title={`清除右键手动高亮：${extraHighlights.join('、')}`} onClick={() => setExtraHighlights([])}>清除高亮 ({extraHighlights.length})</button>}</div>
        </section>}
        <div className="document-bar">
          {doc && <div className="session-document-info">
            <strong title={doc.archive ? `${doc.name}\n来源压缩文件：${doc.archive}` : doc.name}>{doc.remote ? doc.name : doc.name.split(/[\\/]/).pop()}</strong>
            {doc.origin && <span className="source-origin" title={doc.origin}>{doc.origin}</span>}
            {doc.archive && <span className="source-origin" title={doc.archive}>本地解压 · {doc.archive.split(/[\\/]/).pop()}</span>}
            <span className="session-document-meta">{size(doc.size)} / {doc.ready ? captureMode ? `${doc.packetCount?.toLocaleString() ?? 0} 个包` : sqliteMode ? 'SQLite' : `${doc.lines.toLocaleString()} 行` : '读取中'}</span>
          </div>}
          {!captureMode && !sqliteMode && <div className="toolbar-right" role="group" aria-label="日志工具"><button onClick={() => { setError(''); setFontDraft(font); setFontSettings(true); }}>字体设置</button><button disabled={!doc} onClick={() => go(0)}>首行</button><button disabled={!doc} onClick={() => go(doc?.ready ? doc.lines : doc?.preview?.length || 0)}>末尾</button><input className="jump-input" aria-label="跳转行号" placeholder="行号" value={jumpInput} onChange={e => setJumpInput(e.target.value)} onKeyDown={e => { if (e.key === 'Enter' && doc?.ready) goOriginal(Math.max(0, (Number(jumpInput) || 1) - 1)); }} /><button disabled={!doc?.ready} onClick={() => goOriginal(Math.max(0, (Number(jumpInput) || 1) - 1))}>跳转</button><button className={following ? 'primary' : ''} aria-pressed={following} disabled={!doc?.ready || doc.compressed || openingState || !!filter || filtering} onClick={() => { const value = !following; setFollowing(value); followingRef.current = value; void run(async () => { try { await api.follow(value); if (value && doc) go(doc.lines); } catch (error) { setFollowing(false); followingRef.current = false; throw error; } }); }}>{following ? '停止跟随' : '实时跟随'}</button></div>}
        </div>
        {filter && <div className="filter-bar"><span title={filter.query}>筛选：{filter.query} · {filter.total.toLocaleString()} 个匹配行{filter.capped ? '（仅展示前 100 万行）' : ''}</span><button onClick={clearFilter}>取消筛选</button></div>}
        {error && <div className="error-banner"><span>{error}</span><button onClick={() => setError('')}>×</button></div>}
        {terminalProtocols.map(mode => <div key={mode} id={slotId(session.id, mode + '-display-slot')} className="shared-telnet-display" style={{ display: telnetPage && terminalMode === mode ? 'flex' : 'none' }} />)}
        <div ref={logDropRef} className={`log-drop-zone${draggingLog ? ' dragging' : ''}`} aria-label="日志查看区域" style={{ display: telnetPage ? 'none' : undefined }}>
        {draggingLog && <div className="log-drop-hint">松开以打开本地文件或文件夹</div>}
        {doc?.documentKind === 'pcap' ? <CaptureViewer key={doc.id} visible={session.active && !telnetPage} doc={doc} loadError={!doc.ready ? error : undefined} /> : doc?.documentKind === 'sqlite' ? <SqliteViewer key={doc.id} doc={doc} /> : doc && reliableDbSlotSize(doc.name) ? <InlineReliableDbViewer key={doc.id} doc={doc} /> : doc ? <LogView visible={session.active && !telnetPage} selectedLine={selectedLine} onBottomChange={bottom => { atBottomRef.current = bottom; }} key={doc.id} rowHeight={logLineHeight(font.size)} doc={doc} filter={filter} onContext={(text, x, y) => setContextMenu({ text, x, y })} words={[...rules.split(/[,，]/).map(s => s.trim().slice(0, 200)).filter(Boolean).slice(0, 12), ...extraHighlights, ...(filter?.query ? [filter.query] : []), ...(!regex && query && query.length <= 2048 ? query.split('*').map(part => part.trim()).filter(Boolean) : [])].filter(word => !suppressedHighlights.some(excluded => sameWord(excluded, word)))} sensitive={sensitive} bookmarks={bookmarks} jump={jump} onSelect={line => { setSelectedLine(line); setSideTab('marks'); setBottomOpen(true); }} onError={setError} /> : <div className="welcome">
          <div className="welcome-drop">
            <span className="welcome-symbol" aria-hidden="true" />
            <h1>拖入文件或文件夹</h1>
            <p>{featureEnabled.ssh ? '也可以连接 SSH 后双击远程文件，或从下载栏选择文件。' : '也可以从下载栏选择文件。'}</p>
          </div>
        </div>}</div>
      {!captureMode && !sqliteMode && <section className={`bottom-panel ${bottomOpen ? 'expanded' : 'collapsed'}`} aria-label="搜索结果与标注"><div className="side-tabs"><button className={sideTab === 'search' ? 'active' : ''} onClick={() => { setSideTab('search'); setBottomOpen(true); }}>搜索结果 {results ? `(${results.count})` : ''}</button><button className={sideTab === 'marks' ? 'active' : ''} onClick={() => { setSideTab('marks'); setBottomOpen(true); }}>标注 ({bookmarks.length})</button><button disabled={!results?.matches.length || exporting} title="导出当前已展示的匹配结果（含行号和日志内容，不含来源文件名），支持 TXT、CSV、JSON" onClick={() => void exportResults()}>{exporting ? '导出中…' : '导出结果'}</button><button className="panel-toggle" aria-expanded={bottomOpen} aria-label={bottomOpen ? '收起结果面板' : '展开结果面板'} onClick={() => setBottomOpen(value => !value)}>{bottomOpen ? '收起 ▾' : '展开 ▴'}</button></div>
        {bottomOpen && <div className="bottom-content">{sideTab === 'search' ? <>{results?.files !== undefined && <small className="batch-summary">已搜索 {results.searchedFiles}/{results.files} 个匹配文件 · {results.count.toLocaleString()} 条匹配</small>}{results?.capped && <p className="hint side-hint">仅展示前 10000 条匹配</p>}{!!results?.truncatedLines && <p className="hint side-hint">{results.truncatedLines} 个超长行仅搜索前 1MB</p>}<div className="inline"><button disabled={!results?.matches.length || openingState} title={shortcuts.previous} onClick={() => void navigateResult(-1)}>上一个</button><span>{results?.matches.length ? Math.max(0, resultIndex + 1) : 0} / {results?.matches.length || 0}</span><button disabled={!results?.matches.length || openingState} title={shortcuts.next} onClick={() => void navigateResult(1)}>下一个</button></div><SearchRows scrollPosition={resultScrollPosition} onCopy={() => setMessage('已复制搜索结果日志')} onError={setError} searching={searching} rowHeight={resultLineHeight(font.size)} results={results} onJump={match => { setResultIndex(results?.matches.indexOf(match) ?? -1); void jumpResult(match); }} /></> : <><div className="mark-form"><small>{selectedLine === null ? '点击日志行号选择要标注的行' : `标注第 ${selectedLine + 1} 行`}</small><input placeholder="添加备注…" value={note} onChange={e => setNote(e.target.value)} /><div className="inline"><input type="color" aria-label="标注颜色" value={color} onChange={e => setColor(e.target.value)} /><button className="primary" disabled={selectedLine === null || !doc?.ready} onClick={() => void run(saveMark)}>保存标注</button></div></div><div className="result-list">{bookmarks.map(mark => <div className="bookmark" key={mark.line}><button className="result" style={{ borderLeft: `3px solid ${mark.color}` }} onClick={() => goOriginal(mark.line)}><small>第 {mark.line + 1} 行</small><span>{mark.note}</span></button><button title="删除标注" onClick={() => void run(async () => { if (!doc) return; const updated = bookmarks.filter(b => b.line !== mark.line); await api.saveBookmarks(doc.bookmarkKey, updated); setBookmarks(updated); })}>×</button></div>)}</div></>}
</div>}
      </section>}
        </div>
        <div className="embedded-telnet">{terminalProtocols.filter(mode => featureEnabled[mode]).map(mode => <TerminalPage key={mode} protocol={mode}
          serialSeed={mode === 'serial' && seed?.kind === 'serial' ? seed.node : undefined}
          telnetFiles={mode === 'telnet' ? { profiles, status: syncTelnetFiles, editor: linkEditor } : undefined} onSshReconnect={() => void run(() => connectSsh(lastSshProfile.current || profile))} seed={mode === 'telnet' && seed?.kind === 'telnet' ? seed.terminal : undefined} active={session.active && terminalMode === mode && !modeSwitching} sshConnection={linked ? '' : connection} sshConnecting={connecting} sshDisconnecting={disconnecting} outputVisible={telnetPage} settingsOpen={directorySettings} font={font} onShowOutput={() => showTerminal(mode)} />)}</div>
        <footer className="status-bar" role="status" title={message}>{message}</footer>
      </main>
      <SidebarDivider side="right" panelId={rightPanelId} collapsed={session.rightCollapsed} onToggle={session.toggleRight} />
      <DownloadedFiles panelId={rightPanelId} autoExpandPaths={autoExpandPaths} paths={downloadedPaths} directories={directories} selected={!doc?.remote ? doc?.name : undefined} disabled={openingState} onRefresh={refreshDownloadedFiles} onError={setError} onOpenFolder={folder => void run(async () => { const result = await api.selectLocalPath(folder); setLocalListing(result.listing); setLocalPathInput(result.listing.path); setFileSource('local'); setSearchScope('folder'); setSelectedFile(''); setFilePattern(''); setFilenameFromSelection(false); setSelectionListPattern(''); setMessage(`本地文件夹 · ${result.listing.entries.filter(entry => !entry.directory).length} 个文件`); })} onOpen={file => void openLogFile(file, 'downloaded')} />

    </div>
    {sshEditor && <NodeEditor<Profile> title="SSH 目标服务器节点" initialId={sshEditor.id} initialDraft={sshEditor.draft}
      headerExtra={sshEditor.hint && <small className="hint">{sshEditor.hint}</small>}
      nodes={profiles.map(p => ({ id: p.name, label: `${p.name} · ${p.username}@${p.host}:${p.port}` }))}
      createDraft={() => ({ ...emptySsh })} load={async id => ({ ...emptySsh, ...await api.loadProfile(id, false) })}
      save={async (draft, id) => { await saveCurrentProfile(draft, id); setMessage('连接配置已保存'); }}
      remove={connecting ? undefined : deleteCurrentProfile} onClose={() => setSshEditor(null)}>
      {(draft, setDraft, id) => <SshTargetFields key={id} draft={draft} setDraft={setDraft} library={jumpLibrary} />}
    </NodeEditor>}
    {jumpPrompt && <JumpNodeEditor key={jumpPrompt.id} initialId={jumpPrompt.id} initialDraft={jumpPrompt.jump}
      hint={jumpPrompt.error || '请输入跳板机的登录密码，保存后再连接目标服务器。'}
      library={jumpLibrary} onUse={jump => associateJump(jumpPrompt.target, jump)} onClose={() => setJumpPrompt(null)} />}
    {fontSettings && <div className="settings-backdrop" onClick={() => !fontSaving && setFontSettings(false)}><form className="directory-settings font-settings" role="dialog" aria-label="日志字体设置" onClick={e => e.stopPropagation()} onSubmit={e => { e.preventDefault(); setFontSaving(true); void run(async () => { const saved = await api.saveLogFont(fontDraft); setFont(saved); setFontSettings(false); }).finally(() => setFontSaving(false)); }}><div className="panel-title">日志字体设置<button type="button" aria-label="关闭字体设置" disabled={fontSaving} onClick={() => setFontSettings(false)}>×</button></div><label>字体名称<input aria-label="日志字体" list="log-font-options" maxLength={100} required value={fontDraft.family} onChange={e => setFontDraft({ ...fontDraft, family: e.target.value })} /></label><datalist id="log-font-options">{['Cascadia Code', 'Consolas', 'DejaVu Sans Mono', 'JetBrains Mono', 'Fira Code', 'Noto Sans Mono CJK SC', 'Microsoft YaHei'].map(family => <option key={family} value={family} />)}</datalist><label>字号（px）<input aria-label="日志字号" type="number" min={10} max={32} step={1} required value={Number.isNaN(fontDraft.size) ? '' : fontDraft.size} onChange={e => setFontDraft({ ...fontDraft, size: e.target.valueAsNumber })} /></label><p className="hint">可选择或输入本机已安装的字体名称；未安装的字体会使用备用字体。应用后日志正文、搜索结果及 SSH、Telnet 和串口终端同步生效，重启后保留。</p><div className="font-preview" style={{ fontFamily: logFontFamily(fontDraft.family), fontSize: `${Number.isFinite(fontDraft.size) ? Math.max(10, Math.min(32, fontDraft.size)) : 12}px` }}>2026-10-13 12:34:56 INFO 日志字体预览<br />连接成功 · ERROR 0123456789 AaBb<br />罗马数字 Ⅰ Ⅱ Ⅲ Ⅳ Ⅴ Ⅵ Ⅶ Ⅷ Ⅸ Ⅹ Ⅺ Ⅻ<br />混排 name=XⅡ9 · XⅢ9 · DK(机3) · 小写 ⅰ ⅱ ⅲ ⅳ</div>{error && <p className="settings-error">{error}</p>}<div className="inline"><button type="button" disabled={fontSaving} onClick={() => setFontDraft({ ...defaultLogFont })}>恢复默认</button><button className="primary" disabled={fontSaving}>{fontSaving ? '保存中…' : '应用并保存'}</button><button type="button" disabled={fontSaving} onClick={() => setFontSettings(false)}>取消</button></div></form></div>}
    {directorySettings && <div className="settings-backdrop" onClick={() => setDirectorySettings(false)}><section className="directory-settings app-settings" role="dialog" aria-label="设置" onClick={e => e.stopPropagation()}><div className="panel-title settings-heading"><div><strong>设置</strong><small>软件更新与日志模式设置</small></div><button aria-label="关闭目录设置" onClick={() => setDirectorySettings(false)}>×</button></div><div className="settings-groups"><section className="settings-section" aria-labelledby="settings-update-heading"><h2 id="settings-update-heading">软件更新</h2><div className="settings-grid settings-update-grid"><section className="settings-card"><h3>版本与升级</h3><p>检查并安装最新发行版</p><div id={slotId(session.id, "update-settings-slot")} /></section></div></section><section className="settings-section" aria-labelledby="settings-log-heading"><h2 id="settings-log-heading">日志模式设置</h2><div className="settings-grid">{terminalProtocols.map(mode => <section className="settings-card" key={mode}><div className="settings-card-heading"><div><h3>{protocolName[mode]}</h3><p>输出日志与常用命令配置</p></div><label className="feature-toggle"><input type="checkbox" aria-label={protocolName[mode]} disabled={mode === 'serial' && serialPending} checked={featureEnabled[mode]} onChange={e => { const enabled = e.target.checked; if (mode === 'serial') { void run(() => toggleSerial(enabled)); return; } setFeatureEnabled(current => ({ ...current, [mode]: enabled })); if (mode === 'telnet' && !enabled) { syncTelnetFiles(); void run(() => api.telnetClose()); } if (mode === 'ssh' && !enabled && connection && !linked) void run(async () => { await api.disconnect(); setConnection(''); setDoc(null); docRef.current = null; setEntries([]); }); void run(() => api.saveFeatureEnabled(mode, enabled)); }} /><span aria-hidden="true" /></label></div>{featureEnabled[mode] && <div id={slotId(session.id, mode + '-settings-slot')} className="inline terminal-settings-slot" />}</section>)}<section className="settings-card settings-appearance"><h3>外观</h3><p>选择适合当前环境的界面配色</p><label className="theme-picker"><span className="theme-dot" /><select aria-label="颜色主题" value={theme} onChange={e => { const selected = resolveTheme(e.target.value); setTheme(selected); void run(() => api.saveTheme(selected)); }}>{themes.map(item => <option key={item.id} value={item.id}>{item.name}</option>)}</select></label></section><section className="settings-card settings-shortcuts"><h3>搜索结果快捷键</h3><p>快速切换全文搜索中的匹配结果</p>{(['previous', 'next'] as const).map(action => <label key={action}>{action === 'next' ? '下一个结果' : '上一个结果'}<input aria-label={action === 'next' ? '下一个结果快捷键' : '上一个结果快捷键'} readOnly value={shortcuts[action]} onKeyDown={e => { e.preventDefault(); e.stopPropagation(); if (['Shift', 'Control', 'Alt', 'Meta', 'Tab', 'Escape'].includes(e.key)) return; const key = [e.ctrlKey ? 'Ctrl' : '', e.metaKey ? 'Meta' : '', e.altKey ? 'Alt' : '', e.shiftKey ? 'Shift' : '', e.key.length === 1 ? e.key.toUpperCase() : e.key].filter(Boolean).join('+'); const updated = { ...shortcuts, [action]: key }; if (updated.next === updated.previous) { setError('上一个与下一个结果不能使用相同快捷键'); return; } setShortcuts(updated); localStorage.setItem('viewer-shortcuts', JSON.stringify(updated)); }} /></label>)}<small>点击输入框后按下快捷键，自动保存。</small></section><section className="settings-card settings-transfer"><div className="settings-card-heading"><div><h3>文件传输</h3><p>强制覆盖</p></div><label className="feature-toggle"><input type="checkbox" aria-label="强制覆盖" checked={overwriteUpload} disabled={uploading} onChange={e => setOverwriteUpload(e.target.checked)} /><span aria-hidden="true" /></label></div><p className="hint">SSH 上传时覆盖远程同名普通文件，默认关闭；关闭时跳过同名文件。</p></section><section className="settings-card settings-storage"><h3>文件存储</h3><p>管理下载文件、解压文件与自动记录的日志</p>{(['download', 'extract'] as const).map(kind => <label key={kind}>{kind === 'download' ? '下载目录' : '解压目录'}<div className="inline"><input aria-label={kind === 'download' ? '默认下载目录' : '默认解压目录'} readOnly value={directories[kind]} /><button onClick={() => void run(async () => setDirectories(await api.chooseDirectory(kind)))}>选择目录</button></div></label>)}<p className="hint">选择后自动保存。下载按IP/远端文件夹名称/下载时间（YYYY-MM-DD_HH）/原文件名保存，同名文件保留已有文件；远程解压按相同层级归档到压缩包名目录，重名添加编号，完成后自动打开日志。</p></section><section className="settings-card settings-connection-transfer"><h3>登录配置迁移</h3><p>导出或导入 SSH、Telnet 的主机和登录配置</p><div className="inline"><button type="button" disabled={configExporting} onClick={() => void run(exportConnectionConfig)}>{configExporting ? '导出中…' : '导出登录配置'}</button><button type="button" onClick={() => connectionTransferInput.current?.click()}>导入登录配置</button></div><small className="hint">导出文件不包含密码、私钥口令或 Web 令牌；导入后请在对应设置中重新填写。</small>{connectionTransferMessage && <p role="status">{connectionTransferMessage}</p>}<input ref={connectionTransferInput} type="file" accept=".json,application/json" aria-label="导入登录配置文件" hidden onChange={e => { const file = e.target.files?.[0]; e.target.value = ''; if (file) void run(() => importConnectionConfig(file)); }} /></section></div></section></div><footer className="settings-footer"><span>设置更改后自动保存</span><button className="primary" onClick={() => setDirectorySettings(false)}>完成</button></footer></section></div>}
    {contextMenu && <div className="text-context-menu" role="menu" aria-label="日志文本操作" style={{ left: Math.max(4, Math.min(contextMenu.x, window.innerWidth - 244)), top: Math.max(4, Math.min(contextMenu.y, window.innerHeight - 208)) }} onPointerDown={e => e.preventDefault()}>
      <div className="context-selection" title={contextMenu.text}>{contextMenu.text}</div>
      <button role="menuitem" onClick={() => highlightWord(contextMenu.text)}>高亮所有该字符串</button>
      <button role="menuitem" disabled={!doc?.ready || filtering || openingState} onClick={() => void filterWord(contextMenu.text)}>仅显示包含该字符串的行</button>
      <button role="menuitem" onClick={() => unhighlightWord(contextMenu.text)}>取消该字符串高亮</button>
      {filter && <button role="menuitem" onClick={clearFilter}>取消筛选，显示全部日志</button>}
    </div>}
  </div>;
}
function Workspace() {
  const [theme, setTheme] = useState<ThemeId>(() => resolveTheme(document.documentElement.dataset.theme));
  const themeChanged = useRef(false);
  useLayoutEffect(() => {
    document.documentElement.dataset.theme = theme;
  }, [theme]);
  function selectTheme(selected: ThemeId) {
    themeChanged.current = true;
    setTheme(selected);
  }
  function restoreTheme(saved: ThemeId) {
    if (!themeChanged.current) setTheme(saved);
  }
  const [sidebars, setSidebars] = useState(() => {
    try { const saved = JSON.parse(localStorage.getItem('viewer-sidebars') || '{}'); return { left: saved.left === true, right: saved.right === true }; }
    catch { return { left: false, right: false }; }
  });
  function toggleSidebar(side: 'left' | 'right') {
    setSidebars(previous => {
      const next = { ...previous, [side]: !previous[side] };
      try { localStorage.setItem('viewer-sidebars', JSON.stringify(next)); } catch {}
      return next;
    });
  }
  const [tabs, setTabs] = useState<{ id: string; title: string; seed?: SessionSeed }[]>([{ id: 'default', title: '日志查看' }]);
  const [active, setActive] = useState('default');
  const [lastSsh, setLastSsh] = useState('');
  const [fileBrowserHost, setFileBrowserHost] = useState<HTMLDivElement | null>(null);
  const selectedTab = tabs.find(tab => tab.id === active);
  const sourceId = selectedTab?.seed?.kind === 'log' && selectedTab.seed.source === 'remote'
    ? selectedTab.seed.sourceSession : active === 'default' ? lastSsh : undefined;
  const fileBrowserOwner = tabs.some(tab => tab.id === sourceId && (tab.seed?.kind === 'ssh' || tab.seed?.kind === 'telnet')) ? sourceId || '' : '';
  const fileBrowserTab = fileBrowserOwner ? active : '';
  useEffect(() => {
    if (tabs.find(tab => tab.id === active)?.seed?.kind === 'ssh') setLastSsh(active);
  }, [active, tabs]);
  const occupied = useRef(new Set<string>());
  const [serialEnabled, setSerialEnabled] = useState<boolean>();
  const [serialPending, setSerialPending] = useState(false);
  const serialReconnect = useRef(new Map<string, (node: SerialNode) => void>());
  async function toggleSerial(enabled: boolean) {
    setSerialPending(true);
    try {
      await window.viewer.saveFeatureEnabled('serial', enabled);
      setSerialEnabled(enabled);
      if (!enabled) {
        const sessions = tabsRef.current.filter(tab => tab.seed?.kind === 'serial');
        await Promise.all(sessions.map(tab => closeTab(tab.id)));
      }
    } finally { setSerialPending(false); }
  }
  const reconnectHandlers = useRef(new Map<string, (target: TerminalSeed) => void>());
  const tabsRef = useRef(tabs);
  tabsRef.current = tabs;
  function beforeConnect(id: string, seed: SessionSeed) {
    if (seed.kind === 'log') {
      if (seed.source === 'remote') {
        const source = tabsRef.current.find(tab => tab.id === seed.sourceSession);
        const existing = tabsRef.current.find(tab => tab.seed?.kind === 'log' && tab.seed.source === 'remote'
          && tab.seed.sourceSession === seed.sourceSession && tab.seed.path === seed.path);
        const next = existing?.id ?? crypto.randomUUID();
        const profile = source?.seed?.kind === 'ssh' ? source.seed.profile : undefined;
        const filename = seed.path.split('/').pop() || seed.path;
        const owner = profile ? profile.name || profile.host : source?.seed?.kind === 'telnet' ? source.seed.terminal.name : '';
        const title = owner ? `日志 · ${owner} / ${filename}` : `日志 · ${filename}`;
        tabsRef.current = existing
          ? tabsRef.current.map(tab => tab.id === next ? { ...tab, seed } : tab)
          : [...tabsRef.current, { id: next, title, seed }];
        setTabs(tabsRef.current);
        setActive(next);
        return true;
      }
      if (id === 'default') return false;
      if (tabsRef.current.find(tab => tab.id === id)?.seed?.kind === 'ssh') setLastSsh(id);
      tabsRef.current = tabsRef.current.map(tab => tab.id === 'default' ? { ...tab, seed } : tab);
      setTabs(tabsRef.current);
      setActive('default');
      return true;
    }
    if (seed.kind === 'ssh' && id !== 'default') {
      const own = tabsRef.current.find(tab => tab.id === id);
      if (own?.seed?.kind === 'ssh' && sshEndpoint(own.seed.profile) === sshEndpoint(seed.profile)) {
        occupied.current.add(id); return false;
      }
    }
    if (seed.kind === 'serial') {
      if (!serialEnabled || serialPending) return true;
      const existing = tabsRef.current.find(tab => tab.seed?.kind === 'serial' && tab.seed.node.port === seed.node.port);
      if (existing) {
        if (existing.id === id) return false;
        setActive(existing.id);
        serialReconnect.current.get(existing.id)?.(seed.node);
        return true;
      }
    }
    if (seed.kind === 'telnet') {
      const endpoint = telnetEndpoint(seed.terminal);
      const existing = tabsRef.current.find(tab => tab.seed?.kind === 'telnet' && telnetEndpoint(tab.seed.terminal) === endpoint);
      if (existing) {
        if (existing.id === id) { occupied.current.add(id); return false; }
        setActive(existing.id);
        reconnectHandlers.current.get(existing.id)?.(seed.terminal);
        return true;
      }
    }
    if (seed.kind !== 'serial' && id !== 'default' && tabsRef.current.find(tab => tab.id === id)?.seed?.kind === seed.kind && !occupied.current.has(id)) { occupied.current.add(id); return false; }
    const next = crypto.randomUUID();
    const title = seed.kind === 'serial' ? `串口 · ${seed.node.name} · ${seed.node.port}` : seed.kind === 'ssh' ? `SSH · ${seed.profile.name || seed.profile.host}` : `Telnet · ${seed.terminal.name || seed.terminal.host}`;
    const nextTab = { id: next, title, seed };
    tabsRef.current = [...tabsRef.current, nextTab];
    setTabs(tabsRef.current); setActive(next); return true;
  }
  async function closeTab(id: string) {
    if (id === 'default') return;
    try { await window.viewer.sessionClose(id); } catch (error) { console.error(error); return; }
    const index = tabsRef.current.findIndex(tab => tab.id === id);
    if (index === -1) return;
    const next = tabsRef.current.filter(tab => tab.id !== id);
    tabsRef.current = next;
    setTabs(next);
    setActive(current => current === id ? next[Math.min(index, next.length - 1)].id : current);
    occupied.current.delete(id);
  }
  useLayoutEffect(() => {
    const selected = document.querySelector('.session-workspace:not([style*="display: none"]) .workspace-tab.active');
    selected?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  }, [active]);
  const tabBar = <nav className="workspace-tabs" role="tablist" aria-label="会话标签页">{tabs.map(tab => <div key={tab.id} className={`workspace-tab ${active === tab.id ? 'active' : ''}`}><button role="tab" title={tab.seed?.kind === 'log' && tab.id !== 'default' ? `${tab.title}\n${tab.seed.path}` : tab.title} aria-selected={active === tab.id} onClick={() => setActive(tab.id)}>{tab.title}</button>{tab.id !== 'default' && <button aria-label={`关闭 ${tab.title}`} onClick={() => void closeTab(tab.id)}>×</button>}</div>)}</nav>;
  return <>{tabs.map(tab => <SessionContext.Provider key={tab.id} value={{ fileBrowserOwner, fileBrowserTab, fileBrowserHost, setFileBrowserHost, id: tab.id, active: active === tab.id, leftCollapsed: sidebars.left, rightCollapsed: sidebars.right, toggleLeft: () => toggleSidebar('left'), toggleRight: () => toggleSidebar('right'), registerSerialReconnect: callback => {
    serialReconnect.current.set(tab.id, callback);
    return () => { if (serialReconnect.current.get(tab.id) === callback) serialReconnect.current.delete(tab.id); };
  }, registerReconnect: callback => { reconnectHandlers.current.set(tab.id, callback); return () => { if (reconnectHandlers.current.get(tab.id) === callback) reconnectHandlers.current.delete(tab.id); }; }, tabBar, beforeConnect: seed => beforeConnect(tab.id, seed), title: title => setTabs(previous => previous.map(item => item.id === tab.id && item.id !== 'default' ? { ...item, title } : item)) }}><div className="session-workspace" style={{ display: active === tab.id ? undefined : 'none' }}><App serialEnabled={serialEnabled === true} restoreSerial={enabled => setSerialEnabled(current => current ?? enabled)} toggleSerial={toggleSerial} serialPending={serialPending} seed={tab.seed} theme={theme} setTheme={selectTheme} restoreTheme={restoreTheme} /></div></SessionContext.Provider>)}</>;
}
function ClipboardFeedback() {
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout>;
    function showCopied() {
      setCopied(true);
      clearTimeout(timer);
      timer = setTimeout(() => setCopied(false), 1600);
    }
    function onCopy(event: ClipboardEvent) {
      const target = event.target;
      const fieldSelected = (target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement)
        && target.selectionStart !== target.selectionEnd;
      if (fieldSelected || window.getSelection()?.toString()) showCopied();
    }
    function onKeyDown(event: KeyboardEvent) {
      if (event.defaultPrevented || !event.ctrlKey || !event.shiftKey || event.altKey || event.metaKey) return;
      if (event.target instanceof Element && event.target.closest('.xterm')) return;
      const key = event.key.toLowerCase();
      if (key !== 'c' && key !== 'v') return;
      event.preventDefault();
      if (key === 'c') document.execCommand('copy');
      else void window.viewer.pasteClipboard().catch(console.error);
    }
    document.addEventListener('copy', onCopy);
    window.addEventListener('keydown', onKeyDown);
    window.addEventListener('viewer-copied', showCopied);
    return () => {
      clearTimeout(timer);
      document.removeEventListener('copy', onCopy);
      window.removeEventListener('keydown', onKeyDown);
      window.removeEventListener('viewer-copied', showCopied);
    };
  }, []);
  return <div className={copied ? 'clipboard-feedback visible' : 'clipboard-feedback'} aria-live="polite">{copied ? '已复制' : ''}</div>;
}

void migrateLegacyLocalStorage().finally(() => {
  createRoot(document.getElementById('root')!).render(<><Workspace /><ClipboardFeedback /></>);
});
