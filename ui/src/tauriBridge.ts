import { useCallback, useLayoutEffect, useRef, type RefObject } from 'react';
import type { ViewerEvent } from './types';

type TauriGlobal = {
  core: {
    invoke: <T = unknown>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
  };
  event: {
    listen: <T = unknown>(
      event: string,
      handler: (event: { payload: T }) => void,
    ) => Promise<() => void>;
  };
};

function getTauri(): TauriGlobal {
  const tauri = (window as unknown as { __TAURI__?: TauriGlobal }).__TAURI__;
  if (!tauri?.core?.invoke) {
    throw new Error('Tauri runtime is not available');
  }
  return tauri;
}

function decodeBase64ToBytes(value: unknown): Uint8Array {
  if (value instanceof Uint8Array) return value;
  if (Array.isArray(value)) return new Uint8Array(value);
  if (typeof value === 'string') {
    const binary = atob(value);
    const bytes = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i++) {
      bytes[i] = binary.charCodeAt(i);
    }
    return bytes;
  }
  return new Uint8Array(0);
}

async function invokeBackend(method: string, args: unknown[]): Promise<unknown> {
  try {
    const result = await getTauri().core.invoke('viewer_invoke', { method, args });
    if (
      method === 'documentBytes' ||
      (method === 'sessionInvoke' && args[1] === 'documentBytes')
    ) {
      return decodeBase64ToBytes(result);
    }
    return result;
  } catch (err) {
    if (err instanceof Error) throw err;
    throw new Error(String(err));
  }
}

async function performPaste(): Promise<void> {
  const text = String((await invokeBackend('readClipboardText', [])) ?? '');
  if (!text) return;
  const active = document.activeElement;
  if (
    active instanceof HTMLInputElement ||
    active instanceof HTMLTextAreaElement
  ) {
    const start = active.selectionStart ?? active.value.length;
    const end = active.selectionEnd ?? active.value.length;
    active.setRangeText(text, start, end, 'end');
    active.dispatchEvent(new Event('input', { bubbles: true }));
    return;
  }
  try {
    document.execCommand('insertText', false, text);
  } catch {
    // Ignore if element is not editable
  }
}

type NativeFileDropTarget = {
  canDrop?(): boolean;
  onHover?(hovered: boolean): void;
  onDrop(paths: string[]): void;
};

type NativeDragPayload = {
  position: { x: number; y: number };
  paths?: string[];
};

const nativeFileDropTargets = new WeakMap<Element, RefObject<NativeFileDropTarget | null>>();
let hoveredDropTarget: RefObject<NativeFileDropTarget | null> | undefined;
const usingWebView2 = navigator.userAgent.includes('Windows NT');
const absoluteNativePath = usingWebView2 ? /^(?:[a-z]:[\\/]|[\\/]{2})/i : /^\//;

function setHoveredDropTarget(target?: RefObject<NativeFileDropTarget | null>): void {
  if (hoveredDropTarget === target) return;
  hoveredDropTarget?.current?.onHover?.(false);
  hoveredDropTarget = target;
  hoveredDropTarget?.current?.onHover?.(true);
}

function nativeDropTargetAt(position: NativeDragPayload['position']) {
  // Wry reports WebView2 client pixels and GTK/AppKit logical coordinates.
  const scale = usingWebView2 ? window.devicePixelRatio : 1;
  let element = document.elementFromPoint(position.x / scale, position.y / scale);
  while (element) {
    const target = nativeFileDropTargets.get(element);
    if (target) return target.current && target.current.canDrop?.() !== false ? target : undefined;
    element = element.parentElement;
  }
}

export function useNativeFileDrop<T extends HTMLElement>(target: NativeFileDropTarget | null, elementRef?: RefObject<T | null>) {
  const targetRef = useRef(target);
  useLayoutEffect(() => { targetRef.current = target; });
  return useCallback((element: T | null) => {
    if (elementRef) elementRef.current = element;
    if (!element) return;
    nativeFileDropTargets.set(element, targetRef);
    return () => {
      nativeFileDropTargets.delete(element);
      if (elementRef) elementRef.current = null;
      if (hoveredDropTarget === targetRef) setHoveredDropTarget();
    };
  }, [elementRef]);
}

function hasNativeFilePaths(paths: string[] | undefined): paths is string[] {
  return Boolean(paths?.length && paths.every(path => absoluteNativePath.test(path)));
}

function initNativeDragDropBridge(): void {
  const tauri = (window as unknown as { __TAURI__?: TauriGlobal }).__TAURI__;
  if (!tauri?.event?.listen) return;
  let draggingFiles = false;
  function endDrag() {
    draggingFiles = false;
    setHoveredDropTarget();
  }
  void Promise.all([
    tauri.event.listen<NativeDragPayload>('tauri://drag-enter', ({ payload }) => {
      draggingFiles = hasNativeFilePaths(payload.paths);
      setHoveredDropTarget(draggingFiles ? nativeDropTargetAt(payload.position) : undefined);
    }),
    tauri.event.listen<NativeDragPayload>('tauri://drag-over', ({ payload }) => {
      if (draggingFiles) setHoveredDropTarget(nativeDropTargetAt(payload.position));
    }),
    tauri.event.listen<NativeDragPayload>('tauri://drag-drop', ({ payload }) => {
      endDrag();
      if (hasNativeFilePaths(payload.paths)) nativeDropTargetAt(payload.position)?.current?.onDrop(payload.paths);
    }),
    tauri.event.listen('tauri://drag-leave', endDrag),
  ]).catch(console.error);
}

const METHODS = [
  'openRemoteFromSession',
  'sqliteRead',
  'documentBytes',
  'sessionInvoke',
  'sessionClose',
  'updateState',
  'checkForUpdates',
  'downloadUpdate',
  'cancelUpdate',
  'installUpdate',
  'openUpdateRelease',
  'revealUpdateInstaller',
  'saveUpdatePreferences',
  'terminalMode',
  'sshTerminalOpen',
  'sshTerminalWrite',
  'sshTerminalResize',
  'sshTerminalClose',
  'confirmLogOverwrite',
  'sshTerminalRecording',
  'sshTerminalSaveOutput',
  'importServerAsJump',
  'webTelnetSearchDevices',
  'webTelnetPassword',
  'webTelnetLogin',
  'webTelnetConnect',
  'webTelnetSetPeriodicSend',
  'serialPorts',
  'confirmSerialNodeDelete',
  'serialConnect',
  'serialWrite',
  'serialClose',
  'serialSetKeepalive',
  'serialRecording',
  'serialSaveOutput',
  'telnetRecording',
  'telnetSaveOutput',
  'confirmTelnetNodeDelete',
  'telnetConnect',
  'telnetWrite',
  'telnetClose',
  'telnetSetKeepalive',
  'downloadedFiles',
  'settings',
  'saveFeatureEnabled',
  'saveTheme',
  'saveSearchHistory',
  'copyText',
  'pasteClipboard',
  'readClipboardText',
  'exportSearchResults',
  'exportJsonConfig',
  'openFolder',
  'saveLogFont',
  'deleteProfile',
  'deleteJumpProfile',
  'saveProfile',
  'loadProfile',
  'loadJumpProfile',
  'saveJumpProfile',
  'connect',
  'disconnect',
  'list',
  'openRemote',
  'openLocal',
  'browseLocalSelection',
  'selectLocalPath',
  'chooseLocalFolder',
  'listLocal',
  'openLocalFile',
  'searchLocalFiles',
  'page',
  'filter',
  'clearFilter',
  'search',
  'cancelSearch',
  'download',
  'upload',
  'extract',
  'extractLocalMatches',
  'cancelTask',
  'follow',
  'saveBookmarks',
  'chooseKey',
  'chooseDirectory',
  'openExtracted',
  'searchFiles',
  'searchExtracted',
  'batchTransfer',
  'chooseCapture',
  'captureRead',
  'captureDetail',
] as const;

if (!(window as unknown as { viewer?: unknown }).viewer) {
  const api: Record<string, unknown> = {};
  for (const name of METHODS) {
    if (name === 'pasteClipboard') {
      api[name] = () => performPaste();
    } else if (name === 'sessionInvoke') {
      api[name] = (id: string, method: string, args: unknown[]) => {
        if (method === 'pasteClipboard') return performPaste();
        return invokeBackend('sessionInvoke', [id, method, args]);
      };
    } else {
      api[name] = (...args: unknown[]) => invokeBackend(name, args);
    }
  }

  api.onEvent = (callback: (event: ViewerEvent) => void): (() => void) => {
    let active = true;
    let unlisten: (() => void) | null = null;
    void getTauri()
      .event.listen<ViewerEvent>('viewer-event', (event) => {
        if (active && event.payload) {
          callback(event.payload);
        }
      })
      .then((fn) => {
        if (active) {
          unlisten = fn;
        } else {
          fn();
        }
      })
      .catch(() => {
        // Ignore listener errors during teardown
      });
    return () => {
      active = false;
      if (unlisten) {
        unlisten();
        unlisten = null;
      }
    };
  };

  (window as unknown as { viewer: unknown }).viewer = api;
  initNativeDragDropBridge();
}

export async function migrateLegacyLocalStorage(): Promise<void> {
  const flagKey = 'legacy-electron-storage-migrated-v2';
  try {
    if (localStorage.getItem(flagKey)) return;
    if (!(window as unknown as { __TAURI__?: TauriGlobal }).__TAURI__?.core?.invoke) return;
    const entries = await invokeBackend('legacyLocalStorage', []) as Record<string, string> | null;
    if (entries && typeof entries === 'object') {
      const idArrayKeys = new Set([
        'direct-telnet-nodes',
        'web-telnet-nodes',
        'telnet-command-groups',
        'ssh-command-groups',
        'telnet-command-streams',
        'ssh-command-streams',
      ]);
      const stringArrayKeys = new Set([
        'telnet-command-devices',
        'ssh-command-devices',
        'telnet-map-filename-history',
        'ssh-map-filename-history',
        'viewer-remote-path-history',
        'viewer-remote-path-favorites',
      ]);
      const isDefaultCommandGroups = (key: string, raw: string): boolean => {
        if (key !== 'telnet-command-groups' && key !== 'ssh-command-groups') return false;
        try {
          const arr = JSON.parse(raw);
          return Array.isArray(arr) && arr.length === 1 && arr[0]?.id === 'default' && arr[0]?.name === '常用';
        } catch {
          return false;
        }
      };
      for (const [k, v] of Object.entries(entries)) {
        if (typeof v !== 'string' || !v) continue;
        const existing = localStorage.getItem(k);
        if (!existing || isDefaultCommandGroups(k, existing)) {
          localStorage.setItem(k, v);
        } else if (idArrayKeys.has(k)) {
          try {
            const cur = JSON.parse(existing);
            const leg = JSON.parse(v);
            if (Array.isArray(cur) && Array.isArray(leg)) {
              const seen = new Set(cur.map((item: { id?: string; name?: string }) => item?.id || item?.name));
              const merged = [...cur, ...leg.filter((item: { id?: string; name?: string }) => !seen.has(item?.id || item?.name))];
              localStorage.setItem(k, JSON.stringify(merged));
            }
          } catch {
            // Keep existing value if malformed
          }
        } else if (stringArrayKeys.has(k)) {
          try {
            const cur = JSON.parse(existing);
            const leg = JSON.parse(v);
            if (Array.isArray(cur) && Array.isArray(leg)) {
              localStorage.setItem(k, JSON.stringify([...new Set([...cur, ...leg])]));
            }
          } catch {
            // Keep existing value if malformed
          }
        }
      }
    }
    localStorage.setItem(flagKey, '1');
  } catch {
    // Never block app startup if legacy storage is unavailable
  }
}
