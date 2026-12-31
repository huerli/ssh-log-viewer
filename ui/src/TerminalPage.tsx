import { useSession, useViewer, slotId, type TerminalSeed } from './session-context';
import type { LogFont, Profile, SerialNode, TerminalProtocol } from './types';
import { logFontFamily } from '../shared/log-font.mjs';
import { createPortal } from 'react-dom';
import { TelnetCommands } from './TelnetCommands';
import { CommandStream } from './CommandStream';
import { Terminal } from '@xterm/xterm';
import { SearchAddon } from '@xterm/addon-search';
import { FitAddon } from '@xterm/addon-fit';
import '@xterm/xterm/css/xterm.css';
import React, { useEffect, useRef, useState } from 'react';
import { TelnetNodeEditor, type EditorMode } from './TelnetNodeEditor';
import { readDirectNodes, readWebNodes, telnetNodesChanged, type DirectNode, type WebNode } from './telnetNodes';
import { TerminalLogSettings } from './TerminalLogSettings';
import { SerialNodeEditor } from './SerialNodeEditor';
import { SerialPortPicker, type SerialPickerGroup } from './SerialPortPicker';
import { useSerialPorts } from './serialPorts';
import {
  isTempSerialNode,
  keepaliveTooltip,
  makeTempSerialNode,
  normalizeKeepalive,
  readSerialNodes,
  serialKeepalivePayload,
  serialLineEndings,
  serialNodeShortParams,
  serialSummary,
  serialTabTitle,
  subscribeSerialNodes,
} from './serialNodes';

const SERIAL_SHORTCUT_LINE_DELAY_MS = 350;

function waitForSerialLine(signal: AbortSignal) {
  return new Promise<void>(resolve => {
    if (signal.aborted) { resolve(); return; }
    const timer = window.setTimeout(finish, SERIAL_SHORTCUT_LINE_DELAY_MS);
    function finish() {
      window.clearTimeout(timer);
      signal.removeEventListener('abort', finish);
      resolve();
    }
    signal.addEventListener('abort', finish, { once: true });
  });
}

function WebTelnetPeriodicSend({ connectionId }: { connectionId?: string }) {
  const api = useViewer();
  const [enabled, setEnabled] = useState(false);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState('');

  async function toggle(checked: boolean) {
    if (!connectionId || pending) return;
    setPending(true);
    setError('');
    try {
      await api.webTelnetSetPeriodicSend(checked, connectionId);
      setEnabled(checked);
    } catch (cause) {
      setError(String(cause));
    } finally {
      setPending(false);
    }
  }

  return <>
    <label title="勾选后 40 秒首次发送，断开连接后自动停止">
      <input type="checkbox" checked={enabled} disabled={!connectionId || pending} onChange={e => void toggle(e.target.checked)} />
      每 40 秒发送 net-link 7
    </label>
    {error && <small role="alert">{error}</small>}
  </>;
}

export type TelnetFiles = {
  profiles: Profile[];
  status(target?: TerminalSeed): void;
  editor: React.RefObject<(() => void) | null>;
};

export function TerminalPage({ telnetFiles, protocol, active, onShowOutput, font, settingsOpen, sshConnection = '', sshConnecting = false, sshDisconnecting = false, outputVisible, seed, serialSeed, onSshReconnect }: { telnetFiles?: TelnetFiles; onSshReconnect(): void; seed?: TerminalSeed; serialSeed?: SerialNode; protocol: TerminalProtocol; active: boolean; settingsOpen: boolean; onShowOutput(): void | Promise<void>; font: LogFont; sshConnection?: string; sshConnecting?: boolean; sshDisconnecting?: boolean; outputVisible: boolean }) {
  const api = useViewer();
  const session = useSession();
  const connectButton = useRef<HTMLButtonElement>(null);
  const autoStarted = useRef(false);
  const connectLock = useRef(false);
  const filesRef = useRef(telnetFiles);
  filesRef.current = telnetFiles;
  const lastTelnetAttempt = useRef<TerminalSeed | undefined>(seed);
  const reconnectRef = useRef<() => void>(() => {});
  const everConnected = useRef(false);
  const isSsh = protocol === 'ssh';
  const isTelnet = protocol === 'telnet';
  const isSerial = protocol === 'serial';
  const label = isSsh ? 'SSH' : isSerial ? '串口' : 'Telnet';
  const eventPrefix = isSsh ? 'ssh-terminal' : protocol;
  const activeRef = useRef(active);
  activeRef.current = active;
  const sshDisconnectingRef = useRef(sshDisconnecting);
  sshDisconnectingRef.current = sshDisconnecting;
  const outputVisibleRef = useRef(outputVisible);
  outputVisibleRef.current = outputVisible;
  const write = isSsh ? api.sshTerminalWrite : isSerial ? api.serialWrite : api.telnetWrite;
  const disconnectedMessage = isSsh ? 'SSH 已断开，按回车或点击连接重连' : isSerial ? '串口未连接，请核对端口后点击连接' : '设备未连接，按回车或点击连接重连；Web 登录成功不代表设备终端已连接';
  const [displaySlot, setDisplaySlot] = useState<HTMLElement | null>(null);
  const [settingsSlot, setSettingsSlot] = useState<HTMLElement | null>(null);
  useEffect(() => { setSettingsSlot(settingsOpen ? document.getElementById(slotId(session.id, protocol + '-settings-slot')) : null); }, [settingsOpen, session.id, protocol]);
  const [sshStatusSlot, setSshStatusSlot] = useState<HTMLElement | null>(null);
  useEffect(() => { if (isSsh) { setSshStatusSlot(document.getElementById(slotId(session.id, 'ssh-status-slot'))); } }, []);
  const [connectionSlot, setConnectionSlot] = useState<HTMLElement | null>(null);
  useEffect(() => {
    setConnectionSlot(document.getElementById(slotId(session.id, protocol + '-connection-slot')));
    // Other tabs only host the serial selector. A new serial tab owns the actual terminal.
    if (!isSerial || serialSeed) setDisplaySlot(document.getElementById(slotId(session.id, protocol + '-display-slot')));
  }, [session.id, protocol, isSerial, serialSeed]);
  useEffect(() => { if (seed && connectionSlot && !autoStarted.current) { autoStarted.current = true; connectButton.current?.click(); } }, [connectionSlot]);
  const showOutputRef = useRef(onShowOutput);
  showOutputRef.current = onShowOutput;
  const [serialNodes, setSerialNodes] = useState(() => isSerial ? readSerialNodes() : []);
  const [serialNodeId, setSerialNodeId] = useState(serialSeed && !isTempSerialNode(serialSeed) ? serialSeed.id : '');
  const [tempPort, setTempPort] = useState(serialSeed && isTempSerialNode(serialSeed) ? serialSeed.port : '');
  const [serialEditor, setSerialEditor] = useState(false);
  const serialDiscovery = useSerialPorts(isSerial);
  const serialNode = serialNodes.find(node => node.id === serialNodeId);
  const serialTarget = serialNode || (tempPort ? makeTempSerialNode(tempPort) : undefined);
  const onlineSerialPaths = React.useMemo(() => new Set(serialDiscovery.ports.map(port => port.path)), [serialDiscovery.ports]);
  const savedSerialPaths = React.useMemo(() => new Set(serialNodes.map(node => node.port)), [serialNodes]);
  const unsavedSerialPorts = React.useMemo(
    () => serialDiscovery.ports.filter(port => !savedSerialPaths.has(port.path)),
    [serialDiscovery.ports, savedSerialPaths],
  );
  // Editing or selecting a saved node never changes the settings of an open port.
  const openedSerial = useRef<SerialNode | undefined>(undefined);
  const serialEnding = () => serialLineEndings[openedSerial.current?.end ?? 'CRLF'];
  useEffect(() => {
    if (isSerial) return subscribeSerialNodes(() => setSerialNodes(readSerialNodes()));
  }, [isSerial]);
  const [webMode, setWebMode] = useState(seed?.webMode || false);
  const [webConnectionId, setWebConnectionId] = useState<string>();
  const connectedWebModeRef = useRef(Boolean(seed?.webMode));
  const webLineRef = useRef('');
  const [webNodes, setWebNodes] = useState<WebNode[]>(() => isTelnet ? readWebNodes() : []);
  const [webNodeId, setWebNodeId] = useState(seed?.webMode ? seed.nodeId || '' : '');
  const [webNodeName, setWebNodeName] = useState(seed?.name || '');
  const [editorMode, setEditorMode] = useState<EditorMode | null>(null);
  function selectWebNode(node?: WebNode) {
    setWebNodeId(node?.id || ''); setWebNodeName(node?.name || '');
    setDevice(''); setDeviceName(''); setDeviceQuery('');
    setWebAddress(node?.address || ''); setWebUser(node?.username || '');
    setWebPassword(''); setRememberPassword(node?.rememberPassword ?? true); setTelnetToken('');
  }
  const [webAddress, setWebAddress] = useState(seed?.webAddress || '');
  const [webUser, setWebUser] = useState(seed?.webUser || '');
  const [rememberPassword, setRememberPassword] = useState(seed?.rememberPassword ?? true);
  const [webPassword, setWebPassword] = useState(seed?.webPassword || '');
  const [deviceQuery, setDeviceQuery] = useState('');
  const [deviceSearchError, setDeviceSearchError] = useState('');
  const deviceSearchVersion = useRef(0);
  const [deviceMatches, setDeviceMatches] = useState<{ number: string; name: string; online: boolean }[]>([]);
  const [deviceSearching, setDeviceSearching] = useState(false);
  const [deviceSearchOpen, setDeviceSearchOpen] = useState(false);
  const [device, setDevice] = useState(seed?.device || '');
  const [deviceName, setDeviceName] = useState(seed?.deviceName || '');
  useEffect(() => {
    const version = ++deviceSearchVersion.current;
    setDeviceMatches([]); setDeviceSearchError(''); setDeviceSearchOpen(false); setDeviceSearching(false);
    if (!isTelnet || !webMode || !deviceQuery.trim() || !webAddress.trim()) return;
    if (!webUser.trim()) {
      setDeviceSearchOpen(true);
      setDeviceSearchError('当前 Web 节点尚未填写账号，请点击「⚙ 设置」填写用户名和密码。');
      return;
    }
    let pending = true;
    const timer = setTimeout(async () => {
      setDeviceSearching(true); setDeviceSearchOpen(true);
      try {
        await api.webTelnetLogin(webAddress, webUser, webPassword);
        if (!pending || deviceSearchVersion.current !== version) return;
        setWebPassword('');
        const matches = await api.webTelnetSearchDevices(webAddress, deviceQuery);
        if (pending && deviceSearchVersion.current === version) setDeviceMatches(matches);
      } catch (error) {
        if (pending && deviceSearchVersion.current === version) setDeviceSearchError(String(error));
      } finally {
        if (pending && deviceSearchVersion.current === version) setDeviceSearching(false);
      }
    }, 220);
    return () => { pending = false; clearTimeout(timer); };
  }, [deviceQuery, webAddress, webUser, webMode, isTelnet]);
  const [telnetToken, setTelnetToken] = useState(seed?.token || '');
  const [directNodes, setDirectNodes] = useState<DirectNode[]>(() => isTelnet ? readDirectNodes() : []);
  const [directNodeId, setDirectNodeId] = useState(seed && !seed.webMode ? seed.nodeId || '' : '');
  const [directNodeName, setDirectNodeName] = useState(seed?.name || '');
  const [host, setHost] = useState(seed?.host || '');
  const [port, setPort] = useState(seed?.port || 23);
  function selectDirectNode(node?: DirectNode) {
    setDirectNodeId(node?.id || ''); setDirectNodeName(node?.name || '');
    setHost(node?.host || ''); setPort(node?.port || 23);
  }
  useEffect(() => {
    if (!isTelnet) return;
    const refreshNodes = () => {
      const direct = readDirectNodes();
      const web = readWebNodes();
      setDirectNodes(direct); setWebNodes(web);
      if (directNodeId) selectDirectNode(direct.find(node => node.id === directNodeId));
      if (!webNodeId) return;
      const selected = web.find(node => node.id === webNodeId);
      if (!selected || selected.address !== webAddress || selected.username !== webUser) selectWebNode(selected);
      else { setWebNodeName(selected.name); setRememberPassword(selected.rememberPassword ?? true); }
    };
    const onStorage = (event: StorageEvent) => {
      if (!event.key || event.key === 'direct-telnet-nodes' || event.key === 'web-telnet-nodes') refreshNodes();
    };
    window.addEventListener(telnetNodesChanged, refreshNodes);
    window.addEventListener('storage', onStorage);
    return () => {
      window.removeEventListener(telnetNodesChanged, refreshNodes);
      window.removeEventListener('storage', onStorage);
    };
  }, [isTelnet, directNodeId, webNodeId, webAddress, webUser]);
  const connectedRef = useRef(false);
  const connectionVersion = useRef(0);
  const serialShortcut = useRef<AbortController | null>(null);
  const sshOpening = useRef(false);
  const pendingSshReconnect = useRef(false);
  const [connected, setConnected] = useState(false);
  useEffect(() => {
    if (!isSerial || !active || !connected) return;
    // Even a short switch away and back must cancel the rest of a multi-line button.
    return () => {
      serialShortcut.current?.abort();
      serialShortcut.current = null;
    };
  }, [isSerial, active, connected]);
  const [status, setStatus] = useState('未连接');
  const [input, setInput] = useState('');
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    if (isSsh && !sshConnection) { connectedRef.current = false; setConnected(false); }
  }, [isSsh, sshConnection]);
  useEffect(() => {
    if (isSsh && pendingSshReconnect.current && !sshDisconnecting && !sshConnecting) {
      pendingSshReconnect.current = false; onSshReconnect();
    }
  }, [isSsh, sshDisconnecting, sshConnecting, onSshReconnect]);
  const [echo, setEcho] = useState(() => !isSsh && !isSerial);
  const echoRef = useRef(echo);
  const [keepaliveEnabled, setKeepaliveEnabled] = useState(false);
  const [keepalivePending, setKeepalivePending] = useState(false);
  const [keepaliveError, setKeepaliveError] = useState('');
  const keepaliveEnabledRef = useRef(false);
  const appliedKeepalive = useRef<{ interval: number; text: string } | null>(null);
  const openedDirectId = useRef('');
  function resetKeepalive() {
    keepaliveEnabledRef.current = false;
    setKeepaliveEnabled(false);
    setKeepaliveError('');
    appliedKeepalive.current = null;
  }
  const [logFile, setLogFile] = useState('');
  const [logError, setLogError] = useState('');
  const [searchText, setSearchText] = useState('');
  const [caseSensitive, setCaseSensitive] = useState(false);
  const [regex, setRegex] = useState(false);
  const [searchMessage, setSearchMessage] = useState('');
  const searchInput = useRef<HTMLInputElement>(null);
  const searchingRef = useRef(false);
  const searchAddon = useRef<SearchAddon | null>(null);
  function find(previous = false) {
    searchingRef.current = Boolean(searchText);
    if (!searchText) { searchAddon.current?.clearDecorations(); setSearchMessage(''); return; }
    if (regex) { try { new RegExp(searchText); } catch { setSearchMessage('正则表达式无效'); return; } }
    const options = { caseSensitive, regex, decorations: { matchBackground: '#8a6500', matchOverviewRuler: '#eab308', activeMatchBackground: '#2563eb', activeMatchColorOverviewRuler: '#60a5fa', activeMatchBorder: '#ffffff' } };
    const found = previous ? searchAddon.current?.findPrevious(searchText, options) : searchAddon.current?.findNext(searchText, options);
    if (!found) setSearchMessage('没有匹配内容');
  }
  useEffect(() => {
    searchAddon.current?.clearDecorations();
    if (searchText) find();
  }, [caseSensitive, regex]);
  const fitRef = useRef<FitAddon | null>(null);
  const fontRef = useRef(font);
  fontRef.current = font;
  const viewport = useRef<HTMLDivElement>(null);
  const terminal = useRef<Terminal | null>(null);
  useEffect(() => {
    if (!displaySlot || !viewport.current) return;
    const colors = getComputedStyle(document.documentElement);
    const term = new Terminal({ allowProposedApi: true, convertEol: true, cursorBlink: true, fontSize: fontRef.current.size, fontFamily: logFontFamily(fontRef.current.family), scrollback: 10000, theme: { background: colors.getPropertyValue('--log').trim(), foreground: colors.getPropertyValue('--text').trim() } });
    const fit = new FitAddon();
    fitRef.current = fit;
    term.loadAddon(fit);
    const search = new SearchAddon();
    term.loadAddon(search);
    searchAddon.current = search;
    const searchResult = search.onDidChangeResults(result => setSearchMessage(result.resultCount ? (result.resultIndex + 1) + ' / ' + result.resultCount : '没有匹配内容'));
    term.open(viewport.current!);
    fit.fit();
    terminal.current = term;
    const syncTheme = () => {
      const css = getComputedStyle(document.documentElement);
      term.options.theme = { background: css.getPropertyValue('--log').trim(), foreground: css.getPropertyValue('--text').trim(), cursor: css.getPropertyValue('--text').trim(), selectionBackground: '#3b82f680' };
    };
    syncTheme();
    const themeObserver = new MutationObserver(syncTheme);
    themeObserver.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] });
    term.attachCustomKeyEventHandler(e => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'f') { if (e.type === 'keydown') { e.preventDefault(); searchInput.current?.focus(); searchInput.current?.select(); } return false; }
      if (!(e.ctrlKey || e.metaKey) || e.altKey) return true;
      const key = e.key.toLowerCase();
      if (key === 'c' && (e.shiftKey || e.metaKey || term.hasSelection())) {
        if (e.type === 'keydown') {
          e.preventDefault();
          const text = term.getSelection();
          if (text) void api.copyText(text).then(() => {
            window.dispatchEvent(new Event('viewer-copied'));
          }).catch(error => setStatus(String(error)));
        }
        return false;
      }
      if (key === 'v') {
        if (e.type === 'keydown') {
          e.preventDefault();
          void api.readClipboardText().then(text => {
            if (text && activeRef.current && terminal.current === term && term.textarea === document.activeElement) term.paste(text);
          }).catch(error => setStatus(String(error)));
        }
        return false;
      }
      return true;
    });
    const input = term.onData(text => {
      if (!activeRef.current) return;
      if (!connectedRef.current || (isSsh && sshDisconnectingRef.current)) {
        if (text === '\r' || text === '\n' || text === '\r\n') {
          if (!connectLock.current) reconnectRef.current();
        } else setStatus(disconnectedMessage);
        return;
      }
      if (isSsh) { void write(text).catch(error => setStatus(String(error))); return; }
      if (isTelnet && connectedWebModeRef.current) {
        if (text === '\x03') {
          webLineRef.current = ''; term.write('^C\r\n');
          void api.telnetWrite(text).catch(error => setStatus(String(error)));
          return;
        }
        for (const char of text.replace(/\r\n/g, '\r')) {
          if (char === '\r' || char === '\n') {
            const command = webLineRef.current; webLineRef.current = '';
            term.write('\r\n');
            if (command.trim()) void api.telnetWrite(command + '\n').catch(error => setStatus(String(error)));
          } else if (char === '\x7f' || char === '\b') {
            if (webLineRef.current) { webLineRef.current = [...webLineRef.current].slice(0, -1).join(''); if (echoRef.current) term.write('\b \b'); }
          } else if (char >= ' ' && !text.startsWith('\x1b')) {
            webLineRef.current += char;
            if (echoRef.current) term.write(char);
          }
        }
        return;
      }
      if (echoRef.current) {
        if (text === '\r') term.write('\r\n');
        else if (text === '\x7f' || text === '\b') term.write('\b \b');
        else if (text === '\x03') term.write('^C\r\n');
        else if (!text.startsWith('\x1b')) term.write(isSerial ? text.replace(/\r\n?|\n/g, '\r\n') : text);
      }
      if (isSerial) {
        const end = serialEnding();
        if (/^(?:\r\n?|\n)$/.test(text)) {
          if (!end) return;
          // Some consoles submit on both CR and LF. Keep an interactive Enter
          // (CR) or Ctrl+J (LF) to one byte, even with a CRLF command suffix.
          text = end === '\r\n' ? (text === '\n' ? '\n' : '\r') : end;
        } else if (end) {
          text = text.replace(/\r\n?|\n/g, end);
        }
      }
      const version = connectionVersion.current;
      void write(text).catch(error => { if (version === connectionVersion.current) setStatus(String(error)); });
    });
    const unsubscribe = api.onEvent(e => {
      if (isTelnet && (e.type === 'web-telnet-periodic-sent' || e.type === 'telnet-keepalive-sent') && echoRef.current) {
        term.writeln(e.message || '');
      }
      if (e.type === eventPrefix + '-data') {
        const position = term.buffer.active.viewportY;
        term.write(e.message || '', () => { if (searchingRef.current) term.scrollToLine(position); });
      }
      if (e.type === eventPrefix + '-log-error') setLogError(e.message || e.error || '日志写入失败');
      if (e.type === eventPrefix + '-log-file' && e.file) { setLogFile(e.file); setLogError(''); }
      if (e.type === eventPrefix + '-status') {
        if (isSerial && e.message !== '已连接' && connectedRef.current) connectionVersion.current++;
        // The backend retains the last output for Save As until a new session begins.
        const nextConnected = e.message === '已连接';
        if (connectedRef.current !== nextConnected) resetKeepalive();
        connectedRef.current = nextConnected;
        setConnected(connectedRef.current);
        setStatus(e.message || '');
        if (isTelnet) {
          setWebConnectionId(connectedRef.current ? e.connectionId : undefined);
          filesRef.current?.status(connectedRef.current ? lastTelnetAttempt.current : undefined);
        }
        if (connectedRef.current) {
          everConnected.current = true;
          setLogFile(e.file || '');
          setLogError('');
          if (activeRef.current && outputVisibleRef.current) requestAnimationFrame(() => {
            if (terminal.current === term && activeRef.current && outputVisibleRef.current) { fit.fit(); term.focus(); }
          });
        }
      }
    });
    const terminalResize = term.onResize(({ cols, rows }) => { if (isSsh && connectedRef.current) void api.sshTerminalResize(cols, rows).catch(error => setStatus(String(error))); });
    const resize = new ResizeObserver(() => { if (viewport.current?.clientWidth) fit.fit(); });
    resize.observe(viewport.current!);
    return () => {
      connectionVersion.current++;
      connectedRef.current = false;
      resize.disconnect(); terminalResize.dispose(); themeObserver.disconnect();
      searchResult.dispose(); searchAddon.current = null; fitRef.current = null;
      unsubscribe(); input.dispose(); term.dispose(); terminal.current = null;
    };
  }, [displaySlot]);
  useEffect(() => {
    const term = terminal.current;
    if (!term) return;
    term.options.fontSize = font.size;
    term.options.fontFamily = logFontFamily(font.family);
    let active = true;
    document.fonts.ready.then(() => { if (active) fitRef.current?.fit(); });
    return () => { active = false; };
  }, [font.family, font.size, displaySlot]);
  useEffect(() => {
    if (active) requestAnimationFrame(() => { fitRef.current?.fit(); });
    // Switching to the other terminal page only hides this view.  Keep the
    // SSH session state intact so returning to the page reuses the existing
    // shell instead of opening a second session (or showing it as closed).
  }, [active]);
  async function send(text: string) {
    if (!activeRef.current) return;
    if (!connectedRef.current || (isSsh && sshDisconnecting)) {
      if (!text.trim() && !connectLock.current) reconnectRef.current();
      else setStatus(disconnectedMessage);
      return;
    }
    const version = connectionVersion.current;
    void showOutputRef.current();
    if (!isSsh && echoRef.current) terminal.current?.write(text + '\r\n');
    const end = isSsh ? '\r' : isSerial ? serialEnding() : connectedWebModeRef.current ? '\n' : '\r\n';
    if (!text && !end) return;
    try { await write(text + end); }
    catch (error) { if (connectionVersion.current === version) setStatus(String(error)); }
  }

  async function sendTerminalCommand(command: string, signal?: AbortSignal) {
    if (!activeRef.current || !connectedRef.current || (isSsh && sshDisconnectingRef.current)) throw new Error('终端未连接');
    const web = isTelnet && connectedWebModeRef.current;
    const text = web && !/^send(?:\s|$)/i.test(command) ? 'send ' + command : command;
    const version = connectionVersion.current;
    await showOutputRef.current();
    if (signal?.aborted) return;
    if (connectionVersion.current !== version || !activeRef.current || !connectedRef.current || (isSsh && sshDisconnectingRef.current)) throw new Error('终端未连接');
    if (!isSsh && echoRef.current) terminal.current?.write(text + '\r\n');
    await write(text + (isSsh ? '\r' : isSerial ? serialEnding() : web ? '\n' : '\r\n'));
  }

  async function sendCommandLines(command: string, signal?: AbortSignal) {
    const lines = command.trim().replace(/(?:\\r|\\n|[\r\n])+$/g, '')
      .split(/\r\n|\r|\n/).map(line => line.trim()).filter(Boolean);
    const version = connectionVersion.current;
    for (const [index, line] of lines.entries()) {
      if (index > 0) await new Promise(resolve => setTimeout(resolve, 10));
      if (signal?.aborted || connectionVersion.current !== version || !activeRef.current || !connectedRef.current) return;
      await sendTerminalCommand(line, signal);
    }
  }

  async function sendSerialShortcutLines(command: string) {
    if (serialShortcut.current) return;
    const lines = Array.from(command.matchAll(/([^\r\n]+)(\r\n?|\n|$)/g))
      .filter(([, text]) => text.trim());
    if (lines.length < 2) return sendCommandLines(command);

    const version = connectionVersion.current;
    const operation = new AbortController();
    serialShortcut.current = operation;
    const configuredEnd = serialEnding();
    // CRLF consoles can submit once for CR and again for LF; mirror a physical Enter.
    const lineEnd = configuredEnd === '\r\n' ? '\r' : configuredEnd;
    try {
      await showOutputRef.current();
      for (const [index, [, text, separator]] of lines.entries()) {
        if (index > 0) await waitForSerialLine(operation.signal);
        if (operation.signal.aborted || connectionVersion.current !== version || !activeRef.current || !connectedRef.current) return;
        const ending = lineEnd || (index < lines.length - 1 ? separator : '');
        if (echoRef.current) terminal.current?.write(text + (ending ? '\r\n' : ''));
        await write(text + ending);
      }
    } finally {
      if (serialShortcut.current === operation) serialShortcut.current = null;
    }
  }

  async function sendShortcut(command: string) {
    if (!connectedRef.current) {
      if (isSerial) setStatus(disconnectedMessage);
      else await send('');
      return;
    }
    const version = connectionVersion.current;
    terminal.current?.focus();
    try {
      if (isSerial) await sendSerialShortcutLines(command);
      else await sendCommandLines(command);
    } catch (error) {
      if (connectionVersion.current === version) setStatus(String(error));
    }
  }

  async function openSshTerminal() {
    if (sshOpening.current) return;
    sshOpening.current = true;
    const attempt = ++connectionVersion.current;
    setBusy(true); setStatus('连接中…');
    if (!everConnected.current) terminal.current?.reset(); searchAddon.current?.clearDecorations();
    setSearchText(''); setSearchMessage(''); searchingRef.current = false;
    try { fitRef.current?.fit(); await api.sshTerminalOpen(terminal.current?.cols || 80, terminal.current?.rows || 24); }
    catch (error) { if (connectionVersion.current === attempt) setStatus(String(error)); }
    finally { if (connectionVersion.current === attempt) { sshOpening.current = false; setBusy(false); } }
  }
  useEffect(() => {
    if (isSsh && active && outputVisible && sshConnection && displaySlot && !connectedRef.current) void openSshTerminal();
  }, [isSsh, active, outputVisible, sshConnection, displaySlot]);
  const currentTelnet: TerminalSeed = { nodeId: webMode ? webNodeId : directNodeId, host, port, name: webMode ? webNodeName : directNodeName, webMode, webAddress, webUser, webPassword, rememberPassword, device, deviceName, token: telnetToken };
  function selectTarget(target: TerminalSeed) {
    setWebMode(target.webMode);
    if (target.webMode) {
      selectWebNode(webNodes.find(n => n.id === target.nodeId));
      setDevice(target.device);
      setDeviceName(target.deviceName);
    } else selectDirectNode(directNodes.find(n => n.id === target.nodeId));
  }
  useEffect(() => {
    if (!isTelnet) return;
    return session.registerReconnect(target => {
      if (connectedRef.current) { void showOutputRef.current(); requestAnimationFrame(() => terminal.current?.focus()); }
      else if (!connectLock.current) {
        // A saved node may share the same endpoint with another node but use a different SSH binding.
        lastTelnetAttempt.current = target;
        selectTarget(target);
        reconnectRef.current();
      }
    });
  }, [session.registerReconnect, directNodes, webNodes]);
  React.useImperativeHandle(telnetFiles?.editor, () => () => {
    const target = lastTelnetAttempt.current;
    if (!target) return;
    selectTarget(target);
    setEditorMode(target.webMode ? 'web' : 'direct');
  });
  async function connectTelnet(reuseOriginal = false) {
    const target: TerminalSeed = reuseOriginal && lastTelnetAttempt.current ? lastTelnetAttempt.current : currentTelnet;
    const { host, port, webMode, webAddress, webUser, webPassword, rememberPassword, device, deviceName, token: telnetToken } = target;
    const webNodeName = target.name, directNodeName = target.name;
    if (!webMode && !host.trim()) { setEditorMode('direct'); setStatus('请在设置中填写主机和端口'); return; }
    if (webMode && !webAddress.trim()) { setEditorMode('web'); setStatus('请在设置中填写服务地址'); return; }
    if (webMode && (!device.trim() || !telnetToken) && !webUser.trim()) { setEditorMode('web'); setStatus('请在设置中填写用户名和密码'); return; }
    if (connectLock.current) return; if (session.beforeConnect({ kind: 'telnet', terminal: target })) return; if (connectedRef.current) { await showOutputRef.current(); terminal.current?.focus(); return; } lastTelnetAttempt.current = target; connectedWebModeRef.current = Boolean(webMode); connectLock.current = true; session.title(`Telnet · ${webMode ? webNodeName || device : directNodeName || host}`); const attempt = ++connectionVersion.current; const current = () => connectionVersion.current === attempt; setBusy(true); await showOutputRef.current();
      if (!everConnected.current) terminal.current?.reset();
      searchAddon.current?.clearDecorations();
      setSearchText(''); setSearchMessage(''); searchingRef.current = false;
      webLineRef.current = '';
      connectedRef.current = false; setConnected(false); resetKeepalive(); setStatus('连接中…'); try { if (webMode) {
        openedDirectId.current = '';
        if (!webAddress.trim()) { setEditorMode('web'); setStatus('请在设置中填写服务地址'); return; }
        if (!device.trim() || !telnetToken) {
          if (!webUser.trim()) { setEditorMode('web'); setStatus('请在设置中填写用户名和密码'); return; }
          if (webPassword) await api.webTelnetPassword(webAddress, webUser, webPassword, rememberPassword);
          if (!current()) return;
          await api.webTelnetLogin(webAddress, webUser, webPassword);
          if (!current()) return;
          setWebPassword('');
        }
        if (!device.trim()) {
          await api.telnetClose();
          setStatus(deviceQuery.trim() ? '请先从搜索结果中选择设备' : 'Web 已登录 · 未连接设备');
          return;
        }
        if (!current()) return;
        await api.webTelnetConnect(webAddress, device.trim(), telnetToken, { name: webNodeName, deviceName });
      } else {
        openedDirectId.current = target.nodeId || '';
        await api.telnetConnect(host, port, directNodeName);
      } } catch (error) { if (current()) setStatus(String(error)); } finally { connectLock.current = false; setBusy(false); }
  }
  async function connectSerial(node?: SerialNode) {
    if (connectLock.current) return;
    if (!node) { setSerialEditor(true); return; }
    if (session.beforeConnect({ kind: 'serial', node })) return;
    if (connectedRef.current) {
      await showOutputRef.current();
      if (activeRef.current) terminal.current?.focus();
      return;
    }
    connectLock.current = true;
    const version = ++connectionVersion.current;
    if (isTempSerialNode(node)) { setSerialNodeId(''); setTempPort(node.port); }
    else { setSerialNodeId(node.id); setTempPort(''); }
    setBusy(true);
    setStatus('连接中…');
    session.title(serialTabTitle(node));
    try {
      await showOutputRef.current();
      if (version !== connectionVersion.current) return;
      openedSerial.current = node;
      setLogError('');
      await api.serialConnect(node);
    } catch (error) {
      if (version === connectionVersion.current) setStatus(String(error));
    } finally {
      connectLock.current = false;
      setBusy(false);
    }
  }
  async function disconnectSerial() {
    if (connectLock.current || !connectedRef.current) return;
    connectLock.current = true;
    connectionVersion.current++;
    connectedRef.current = false;
    setConnected(false);
    resetKeepalive();
    setBusy(true);
    setStatus('断开中…');
    try { await api.serialClose(); setStatus('已断开'); }
    catch (error) { setStatus(String(error)); }
    finally { connectLock.current = false; setBusy(false); }
  }
  useEffect(() => {
    if (!isSerial || !displaySlot) return;
    return session.registerSerialReconnect(node => {
      if (!connectLock.current) {
        if (isTempSerialNode(node)) { setSerialNodeId(''); setTempPort(node.port); }
        else { setSerialNodeId(node.id); setTempPort(''); }
        void connectSerial(node);
      }
    });
  }, [isSerial, displaySlot, session.registerSerialReconnect]);
  useEffect(() => {
    // The terminal and its event subscription must exist before the port starts emitting data.
    if (!isSerial || !serialSeed || !displaySlot || autoStarted.current) return;
    autoStarted.current = true;
    void connectSerial(serialSeed);
  }, [isSerial, serialSeed, displaySlot]);
  reconnectRef.current = () => {
    if (isSsh) {
      if (sshDisconnecting) { pendingSshReconnect.current = true; return; }
      if (sshConnecting || sshOpening.current) return;
      if (sshConnection) void openSshTerminal();
      else onSshReconnect();
    } else if (isSerial) void connectSerial(serialTarget);
    else void connectTelnet(true);
  };
  const liveSerial = connected ? openedSerial.current : undefined;
  const activeSerialKeepalive = (() => {
    const base = liveSerial || serialTarget;
    const saved = base ? serialNodes.find(item => item.id === base.id) : undefined;
    const cfg = normalizeKeepalive(saved || base);
    const payload = base ? serialKeepalivePayload({ ...base, keepaliveInterval: cfg.interval, keepaliveText: cfg.text }) : '\r';
    return { ...cfg, payload };
  })();
  const activeDirectKeepalive = (() => {
    const id = connected ? openedDirectId.current : directNodeId;
    const saved = id ? directNodes.find(item => item.id === id) : undefined;
    const cfg = normalizeKeepalive(saved);
    return { ...cfg, payload: cfg.text + '\r\n' };
  })();
  async function toggleKeepalive(checked: boolean) {
    if (!connectedRef.current || busy || keepalivePending) return;
    const version = connectionVersion.current;
    const cfg = isSerial ? activeSerialKeepalive : activeDirectKeepalive;
    setKeepalivePending(true);
    setKeepaliveError('');
    try {
      if (isSerial) await api.serialSetKeepalive(checked, cfg.interval, cfg.payload);
      else await api.telnetSetKeepalive(checked, cfg.interval, cfg.payload, cfg.text);
      if (connectionVersion.current === version && connectedRef.current) {
        keepaliveEnabledRef.current = checked;
        setKeepaliveEnabled(checked);
        appliedKeepalive.current = checked ? { interval: cfg.interval, text: cfg.text } : null;
      }
    } catch (error) {
      if (connectionVersion.current === version) setKeepaliveError(String(error));
    } finally {
      setKeepalivePending(false);
    }
  }
  useEffect(() => {
    if ((!isSerial && !isTelnet) || !connected || !keepaliveEnabled) return;
    if (isTelnet && connectedWebModeRef.current) return;
    const cfg = isSerial ? activeSerialKeepalive : activeDirectKeepalive;
    if (appliedKeepalive.current?.interval === cfg.interval && appliedKeepalive.current?.text === cfg.text) return;
    appliedKeepalive.current = { interval: cfg.interval, text: cfg.text };
    const version = connectionVersion.current;
    const call = isSerial
      ? api.serialSetKeepalive(true, cfg.interval, cfg.payload)
      : api.telnetSetKeepalive(true, cfg.interval, cfg.payload, cfg.text);
    void call.catch(error => {
      if (connectionVersion.current === version) setKeepaliveError(String(error));
    });
  }, [
    isSerial,
    isTelnet,
    connected,
    keepaliveEnabled,
    activeSerialKeepalive.interval,
    activeSerialKeepalive.text,
    activeSerialKeepalive.payload,
    activeDirectKeepalive.interval,
    activeDirectKeepalive.text,
    activeDirectKeepalive.payload,
    api,
  ]);
  const serialStatusDetail = isSerial && !['已连接', '未连接', '连接中…', '断开中…', '已断开'].includes(status) ? status : '';
  const serialOffline = Boolean(serialTarget && serialDiscovery.scanned && !onlineSerialPaths.has(serialTarget.port));
  const serialChanged = liveSerial && (!serialTarget || liveSerial.id !== serialTarget.id || liveSerial.port !== serialTarget.port
    || serialSummary(liveSerial) !== serialSummary(serialTarget));
  const serialPickerValue = serialNode ? `node:${serialNode.id}` : tempPort ? `port:${tempPort}` : '';
  const serialPickerGroups: SerialPickerGroup[] = isSerial ? [
    {
      label: '已保存节点',
      options: serialNodes.map(node => {
        const online = !serialDiscovery.scanned || onlineSerialPaths.has(node.port);
        return {
          value: `node:${node.id}`,
          label: node.name,
          detail: `${node.port} · ${serialNodeShortParams(node)}`,
          online,
          tag: serialDiscovery.scanned && !online ? '未检测到' : undefined,
        };
      }),
    },
    {
      label: '已检测到的串口（未保存）',
      options: unsavedSerialPorts.map(port => ({
        value: `port:${port.path}`,
        label: port.path,
        detail: port.description || undefined,
        online: true,
      })),
    },
  ] : [];
  const serialTriggerLabel = serialNode
    ? `${serialNode.name} · ${serialNode.port}`
    : tempPort
      ? `${tempPort} · 未保存`
      : undefined;
  const serialTriggerOnline = serialTarget && serialDiscovery.scanned
    ? onlineSerialPaths.has(serialTarget.port)
    : undefined;
  return <section className={active ? "telnet-page" : "inactive-terminal"} data-protocol={protocol} onKeyDownCapture={e => {
    if ((e.target as HTMLElement).closest('dialog')) return;
    if ((e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === 'f') {
      e.preventDefault(); e.stopPropagation();
      const selected = terminal.current?.getSelection();
      if (selected && !selected.includes('\n')) setSearchText(selected);
      searchInput.current?.focus(); searchInput.current?.select();
    }
  }}>
    {connectionSlot && isSerial && createPortal(<section className="telnet-sidebar">
      <div className="panel-title">物理串口
        <span className={`connection-status telnet-connection-status${connected ? ' connected' : busy ? ' connecting' : ''}`} role="status" aria-label="串口连接状态" title={status}>
          {connected ? '已连接' : serialStatusDetail ? '未连接' : status}
        </span>
      </div>
      <div className="inline telnet-controls">
        <SerialPortPicker
          ariaLabel="串口节点"
          placeholder={serialNodes.length || unsavedSerialPorts.length ? '选择串口或节点…' : '未检测到串口，请接入或点设置'}
          value={serialPickerValue}
          triggerLabel={serialTriggerLabel}
          triggerOnline={serialTriggerOnline}
          disabled={busy}
          groups={serialPickerGroups}
          onChange={value => {
            if (value.startsWith('node:')) {
              setSerialNodeId(value.slice(5));
              setTempPort('');
            } else if (value.startsWith('port:')) {
              setSerialNodeId('');
              setTempPort(value.slice(5));
            }
            setStatus(connected ? '已连接' : '未连接');
          }}
        />
        {serialTarget && <div className="serial-meta-row">
          <small title={serialSummary(serialTarget)}>
            {serialNode ? serialSummary(serialNode) : `未保存 · ${serialSummary(serialTarget)}`}
          </small>
          {!serialNode && tempPort && (
            <button type="button" className="serial-save-link" disabled={busy} onClick={() => setSerialEditor(true)}>
              保存为节点
            </button>
          )}
        </div>}
        {serialOffline && liveSerial?.port !== serialTarget?.port && (
          <div className="serial-offline-warn" role="status">
            未检测到 {serialTarget?.port}，请核对端口后连接。
          </div>
        )}
        <div className="telnet-connection-actions">
          <button disabled={busy} onClick={() => setSerialEditor(true)}>⚙ 设置</button>
          <button className="primary" disabled={busy || !serialTarget || liveSerial?.port === serialTarget.port || serialOffline} onClick={() => void connectSerial(serialTarget)}>连接</button>
          <button disabled={busy || !connected} onClick={() => void disconnectSerial()}>断开</button>
          <button onClick={() => terminal.current?.clear()}>清屏</button>
          <label title={keepaliveTooltip(activeSerialKeepalive.interval, activeSerialKeepalive.text)}>
            <input type="checkbox" checked={keepaliveEnabled} disabled={!connected || busy || keepalivePending} onChange={e => void toggleKeepalive(e.target.checked)} />
            空闲保活
          </label>
        </div>
        {keepaliveError && <small role="alert" style={{ color: 'var(--danger)', overflowWrap: 'anywhere' }}>{keepaliveError}</small>}
        {serialChanged && <small role="status" style={{ overflowWrap: 'anywhere' }}>当前收发仍使用 {liveSerial.port} · {serialSummary(liveSerial)}。新参数下次连接生效。</small>}
        {serialStatusDetail && <small role="alert" style={{ color: 'var(--danger)', overflowWrap: 'anywhere' }}>{serialStatusDetail}</small>}
      </div>
    </section>, connectionSlot)}
    {isSerial && serialEditor && <SerialNodeEditor
      nodes={serialNodes}
      selected={serialNode}
      initialPort={!serialNode ? tempPort : ''}
      connected={connected}
      ports={serialDiscovery.ports}
      scanned={serialDiscovery.scanned}
      scanning={serialDiscovery.scanning}
      scanError={serialDiscovery.error}
      onRefresh={serialDiscovery.refresh}
      onClose={() => setSerialEditor(false)}
      onSaved={node => {
        if (connectedRef.current && openedSerial.current && (openedSerial.current.id === node.id || (isTempSerialNode(openedSerial.current) && openedSerial.current.port === node.port))) {
          openedSerial.current = {
            ...openedSerial.current,
            id: node.id,
            name: node.name,
            keepaliveInterval: node.keepaliveInterval,
            keepaliveText: node.keepaliveText,
          };
        }
        setSerialNodeId(node.id);
        setTempPort('');
        setStatus(connected ? '已连接' : '未连接');
      }}
    />}
    {connectionSlot && isTelnet && createPortal(<section className="telnet-sidebar"><div className="panel-title">Telnet <span className={`connection-status telnet-connection-status${connected ? ' connected' : busy ? ' connecting' : ''}`} role="status" aria-label="Telnet 连接状态">{status}</span></div><div className="inline telnet-controls"><select aria-label="Telnet 连接选择" value={(webMode ? webNodeId : directNodeId) || ''} onChange={e => {
      const id = e.target.value;
      const direct = directNodes.find(node => node.id === id);
      if (direct) { selectDirectNode(direct); setWebMode(false); }
      else { selectWebNode(webNodes.find(node => node.id === id)); setWebMode(true); }
    }}>
      <option value="" disabled>{(webMode ? webNodeName || webAddress : directNodeName || host) || (directNodes.length || webNodes.length ? '选择 Telnet 节点…' : '暂无节点，请点设置')}</option>
      {directNodes.length > 0 && <optgroup label="本地直连">
        {directNodes.map(node => <option key={node.id} value={node.id}>本地直连 · {node.name} · {node.host}:{node.port}</option>)}
      </optgroup>}
      {webNodes.length > 0 && <optgroup label="Web 端连接">
        {webNodes.map(node => <option key={node.id} value={node.id}>Web 端连接 · {node.name}{node.preset && !node.username ? '（未填账号）' : ''} · {node.address}</option>)}
      </optgroup>}
    </select>{webMode && <><label>设备/车号<input aria-label="设备号或车号" value={deviceQuery || device} onChange={e => { deviceSearchVersion.current++; setDevice(''); setDeviceName(''); setDeviceQuery(e.target.value); setDeviceMatches([]); setDeviceSearchOpen(false); }} placeholder="输入设备号或车号关键词" /></label>{deviceSearchOpen && <div className="device-search-results" role="listbox" aria-label="设备搜索结果">{deviceSearching ? <small>搜索中…</small> : deviceSearchError ? <small>{deviceSearchError}</small> : deviceMatches.length ? deviceMatches.map(item => <button role="option" aria-selected={device === item.number} key={item.number} title={`车号：${item.name || '未知'} · 设备号：${item.number}`} onClick={() => { deviceSearchVersion.current++; setDevice(item.number); setDeviceName(item.name); setDeviceQuery(''); setDeviceSearchOpen(false); setDeviceSearching(false); }}><i className={`device-status-dot ${item.online ? 'online' : 'offline'}`} aria-label={item.online ? '在线' : '离线'} />{`${item.name || '未知车号'} · ${item.number}`}</button>) : <small>没有匹配的设备</small>}</div>}</>}<div className="telnet-connection-actions"><button onClick={() => setEditorMode(webMode ? 'web' : 'direct')}>⚙ 设置</button><button ref={connectButton} className="primary" disabled={busy || !(webMode ? webAddress.trim() : host.trim())} onClick={() => void connectTelnet()}>连接</button><button onClick={() => { connectionVersion.current++; telnetFiles?.status(); setWebConnectionId(undefined); void api.telnetClose(); connectedRef.current = false; setConnected(false); resetKeepalive(); setStatus('已断开'); }}>断开</button><button onClick={() => terminal.current?.clear()}>清屏</button><label><input type="checkbox" checked={echo} onChange={e => { setEcho(e.target.checked); echoRef.current = e.target.checked; }} />本地回显</label></div>
      {(webConnectionId || (webMode && !connected)) ? <WebTelnetPeriodicSend key={webConnectionId} connectionId={webConnectionId} /> : <>
        <label title={keepaliveTooltip(activeDirectKeepalive.interval, activeDirectKeepalive.text)}>
          <input type="checkbox" checked={keepaliveEnabled} disabled={!connected || busy || keepalivePending} onChange={e => void toggleKeepalive(e.target.checked)} />
          空闲保活
        </label>
        {keepaliveError && <small role="alert" style={{ color: 'var(--danger)', overflowWrap: 'anywhere' }}>{keepaliveError}</small>}
      </>}
    </div></section>, connectionSlot)}
    {isTelnet && editorMode && <TelnetNodeEditor mode={editorMode} onClose={() => setEditorMode(null)} onModeChange={setEditorMode}
      profiles={telnetFiles?.profiles || []} directNodes={directNodes} webNodes={webNodes} initialId={editorMode === 'web' ? webNodeId : directNodeId}
      directDraft={{
        name: directNodeName,
        host,
        port,
        sshProfile: directNodes.find(n => n.id === directNodeId)?.sshProfile,
        keepaliveInterval: directNodes.find(n => n.id === directNodeId)?.keepaliveInterval,
        keepaliveText: directNodes.find(n => n.id === directNodeId)?.keepaliveText,
      }}
      webDraft={{ device, sshByDevice: webNodes.find(n => n.id === webNodeId)?.sshByDevice, name: webNodeName, address: webAddress, username: webUser, remember: rememberPassword, password: webPassword, token: telnetToken }}
      onDirectSaved={node => {
        if (connectedRef.current && !connectedWebModeRef.current && !openedDirectId.current && node.host === host && node.port === port) {
          openedDirectId.current = node.id;
        }
        selectDirectNode(node);
        setWebMode(false);
      }}
      onWebSaved={(node, draft) => {
        if (node.address !== webAddress || node.username !== webUser || (webNodeId && node.id !== webNodeId)) selectWebNode(node);
        if (device !== draft.device.trim()) {
          setDevice(draft.device.trim()); setDeviceName(''); setDeviceQuery('');
        }
        setWebNodeId(node.id); setWebNodeName(node.name); setWebAddress(node.address); setWebUser(node.username);
        setWebPassword(draft.password); setRememberPassword(draft.remember); setTelnetToken(draft.token); setWebMode(true);
      }}
    />}
    {settingsSlot && createPortal(
      <TerminalLogSettings protocol={protocol} connected={connected} file={logFile} logError={logError}
        onApplied={file => { if (file) setLogFile(file); setLogError(''); }} />,
      settingsSlot,
    )}
    {isSsh && sshStatusSlot && createPortal(<span className={`connection-status telnet-connection-status${connected && sshConnection ? ' connected' : busy || sshConnecting ? ' connecting' : ''}`} role="status" aria-label="SSH 终端状态" title={sshConnection ? status : '未连接'}>{sshConnecting ? '连接中…' : sshConnection ? status : '未连接'}</span>, sshStatusSlot)}
    {displaySlot && createPortal(<div className="shared-telnet-content">{isSsh && sshConnection && !connected && !busy && <div className="inline ssh-terminal-toolbar"><button onClick={() => void openSshTerminal()}>重试终端</button></div>}<form className="inline telnet-search" onSubmit={e => { e.preventDefault(); find(); }}><input ref={searchInput} aria-label={"搜索 " + label + " 输出"} placeholder="搜索终端输出（Ctrl+F）" value={searchText} onChange={e => { setSearchText(e.target.value); searchingRef.current = false; setSearchMessage(''); searchAddon.current?.clearDecorations(); }} onKeyDown={e => { if (e.key === 'Escape') { searchingRef.current = false; searchAddon.current?.clearDecorations(); terminal.current?.focus(); } if (e.key === 'Enter' && e.shiftKey) { e.preventDefault(); find(true); } }} /><label title="区分大小写"><input aria-label="区分大小写" type="checkbox" checked={caseSensitive} onChange={e => setCaseSensitive(e.target.checked)} />Aa</label><label><input type="checkbox" checked={regex} onChange={e => setRegex(e.target.checked)} />正则</label><button type="button" disabled={!searchText} onClick={() => find(true)}>上一个</button><button disabled={!searchText}>下一个</button><span aria-live="polite">{searchMessage}</span></form>
    <div className="telnet-output" onClick={() => terminal.current?.focus()}><div ref={viewport} className="telnet-terminal-host" aria-label={label + " 交互终端"} /></div></div>, displaySlot)}
    <TelnetCommands visible={active} protocol={protocol} settingsSlot={settingsSlot} onSend={command => void sendShortcut(command)} streamSlot={(groups, device) => <CommandStream key={device} protocol={protocol} groups={groups} enabled={active && connected && !(isSsh && sshDisconnecting)} send={isSerial ? sendCommandLines : sendTerminalCommand} />} />
    {active && logError && <small className="terminal-feedback" role="status">{logError}</small>}
    {active && <form className="inline"  onSubmit={e => { e.preventDefault(); void send(input); setInput(''); }}><input type="text" aria-label={label + " 输入"} onKeyDown={e => { if (e.key === 'Enter' && (!connectedRef.current || (isSsh && sshDisconnecting)) && !input.trim()) { e.preventDefault(); if (!connectLock.current) reconnectRef.current(); } }} autoComplete="off" value={input} onChange={e => setInput(e.target.value)} placeholder={isSsh ? "输入 SSH 命令，按 Enter 发送" : isSerial ? "输入串口命令，按 Enter 发送" : "输入命令或登录信息，按 Enter 发送"} style={{ flex: 1 }} /><button disabled={!connected}>发送</button></form>}
  </section>;
}
