import { useSession, slotId } from './session-context';
import React, { useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import type { ToolboxUpdaterDialogInstance, UpdateState } from './types';
import '../../../shared/toolbox-updater/ui/toolbox-updater-dialog.css';
import '../../../shared/toolbox-updater/ui/toolbox-updater-dialog.js';

const api = window.viewer;

function summary(update: UpdateState) {
  switch (update.status) {
    case 'checking': return '正在检查新版本…';
    case 'up-to-date': return '当前已是最新版本';
    case 'no_release': return '当前平台暂无安装包';
    case 'available': return '发现可用更新';
    case 'downloading': return `正在下载更新 · ${Math.floor(update.progress || 0)}%`;
    case 'ready': return '更新已下载并通过校验';
    case 'installing': return update.platform === 'linux' ? '正在安装更新，请完成系统授权；安装成功后退出…' : update.platform === 'darwin' ? '正在替换应用并重启…' : '正在打开安装程序…';
    case 'error': return '更新操作失败，可重试';
    default: return '尚未检查更新';
  }
}

export function UpdateControl({ settingsOpen }: { settingsOpen: boolean }) {
  const session = useSession();
  const [update, setUpdate] = useState<UpdateState | null>(null);
  const [saving, setSaving] = useState(false);
  const [settingsSlot, setSettingsSlot] = useState<HTMLElement | null>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const dialogRef = useRef<ToolboxUpdaterDialogInstance | null>(null);

  useEffect(() => {
    const instance = window.ToolboxUpdaterDialog?.create({
      appName: 'SSH Log Viewer',
      trigger: triggerRef.current,
      currentVersion: __APP_VERSION__,
      externalMode: true,
      check: () => api.checkForUpdates().then(value => { if (value) setUpdate(value); }),
      download: () => api.downloadUpdate().then(value => { if (value) setUpdate(value); }),
      cancel: () => api.cancelUpdate().then(value => { if (value) setUpdate(value); }),
      install: () => api.installUpdate().then(value => { if (value) setUpdate(value); }),
      openRelease: () => api.openUpdateRelease().then(value => { if (value) setUpdate(value); }),
      revealInstaller: () => api.revealUpdateInstaller().then(value => { if (value) setUpdate(value); }),
      revealLabel: '显示安装包',
      sourceHint: '当前为源码运行：安装发行版不会覆盖此工作区，安装后请从应用菜单启动新版本。',
      installHint: '安装将退出应用并断开 SSH / Telnet，请先保存工作。',
      autoCheck: {
        checked: true,
        label: '启动时及每 6 小时自动检查更新',
        onChange: (enabled: boolean) => api.saveUpdatePreferences(enabled).then(value => { if (value) setUpdate(value); }),
      },
    }) || null;
    dialogRef.current = instance;
    return () => {
      instance?.destroy();
      dialogRef.current = null;
    };
  }, []);

  useEffect(() => {
    let active = true;
    const unsubscribe = api.onEvent(event => {
      if (event.type === 'update-state' && event.update) setUpdate(event.update);
    });
    void api.updateState().then(value => {
      if (active) setUpdate(previous => previous ?? value);
    }).catch(() => {});
    return () => { active = false; unsubscribe(); };
  }, []);

  useEffect(() => {
    if (update && dialogRef.current) {
      dialogRef.current.applyExternalState(update);
    }
  }, [update]);

  useEffect(() => {
    setSettingsSlot(settingsOpen ? document.getElementById(slotId(session.id, 'update-settings-slot')) : null);
  }, [settingsOpen, session.id]);

  function show() {
    if (!dialogRef.current) return;
    if (update) dialogRef.current.applyExternalState(update);
    dialogRef.current.open();
  }

  const autoCheck = (
    <label className="update-auto-check">
      <input
        aria-label="自动检查更新"
        type="checkbox"
        checked={update?.autoCheck ?? true}
        disabled={!update || saving}
        onChange={event => {
          const enabled = event.target.checked;
          setSaving(true);
          void api.saveUpdatePreferences(enabled)
            .then(value => { if (value) setUpdate(value); })
            .finally(() => setSaving(false));
        }}
      />
      启动时及每 6 小时自动检查
    </label>
  );

  return (
    <>
      <button type="button" ref={triggerRef} className="tbu-update-entry" hidden />
      {settingsSlot && createPortal(
        <>
          <p className="update-card-status">
            当前版本 v{update?.currentVersion || __APP_VERSION__} · {update ? summary(update) : '读取中…'}
          </p>
          {autoCheck}
          <button onClick={show}>检查更新…</button>
        </>,
        settingsSlot,
      )}
    </>
  );
}
