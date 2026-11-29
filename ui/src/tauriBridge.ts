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

const recentDroppedPaths = new Map<string, string>();
let lastDroppedPaths: string[] = [];

function initNativeDragDropBridge(): void {
  const tauri = (window as unknown as { __TAURI__?: TauriGlobal }).__TAURI__;
  if (!tauri?.event?.listen) return;
  void tauri.event.listen<{ paths?: string[] }>('tauri://drag-drop', (event) => {
    const paths = event.payload?.paths;
    if (!Array.isArray(paths)) return;
    lastDroppedPaths = paths;
    recentDroppedPaths.clear();
    for (const fullPath of paths) {
      const normalized = fullPath.replace(/\\/g, '/');
      const base = normalized.split('/').pop() || fullPath;
      recentDroppedPaths.set(base, fullPath);
    }
  });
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
  'sshTerminalRecording',
  'sshTerminalSaveOutput',
  'importServerAsJump',
  'webTelnetSearchDevices',
  'webTelnetPassword',
  'webTelnetLogin',
  'webTelnetConnect',
  'telnetRecording',
  'telnetSaveOutput',
  'telnetConnect',
  'telnetWrite',
  'telnetClose',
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

  api.getPathForFile = (file: File): string => {
    const withPath = file as File & { path?: string };
    if (typeof withPath?.path === 'string' && withPath.path) {
      return withPath.path;
    }
    if (file?.name && recentDroppedPaths.has(file.name)) {
      return recentDroppedPaths.get(file.name) || '';
    }
    if (lastDroppedPaths.length === 1) {
      return lastDroppedPaths[0];
    }
    return '';
  };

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
