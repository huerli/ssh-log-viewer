import React, { useEffect, useRef, useState } from 'react';
import { useViewer } from './session-context';
import { SettingsHint, SettingsIcon } from './SettingsControls';
import type { TerminalProtocol } from './types';

type LogSettingsProps = {
  protocol: TerminalProtocol;
  connected: boolean;
  file: string;
  logError: string;
  onApplied(file: string | null): void;
};

const statusText = {
  loading: '读取中…', idle: '未连接', waiting: '等待输出',
  saving: '自动保存中', stopped: '已停止', error: '写入异常',
};

export function TerminalLogSettings({ protocol, connected, file, logError, onApplied }: LogSettingsProps) {
  const api = useViewer();
  const [applied, setApplied] = useState('');
  const [draft, setDraft] = useState('printable');
  const [overwrite, setOverwrite] = useState(false);
  const [pending, setPending] = useState(false);
  const [message, setMessage] = useState('');
  const [problem, setProblem] = useState('');
  const [revision, setRevision] = useState(0);
  const currentFile = useRef('');
  const record = protocol === 'ssh' ? api.sshTerminalRecording : protocol === 'serial' ? api.serialRecording : api.telnetRecording;
  const saveOutput = protocol === 'ssh' ? api.sshTerminalSaveOutput : protocol === 'serial' ? api.serialSaveOutput : api.telnetSaveOutput;

  useEffect(() => {
    let cancelled = false;
    setProblem('');
    void api.settings().then(settings => {
      if (cancelled) return;
      const mode = settings[`${protocol}LogMode`] || 'printable';
      setDraft(mode);
      setApplied(mode);
    }).catch(error => { if (!cancelled) setProblem(String(error)); });
    return () => { cancelled = true; };
  }, [api, protocol, revision]);

  useEffect(() => {
    currentFile.current = connected ? file : '';
    setOverwrite(false);
    return () => { currentFile.current = ''; };
  }, [connected, file]);

  useEffect(() => {
    if (!message) return;
    const timeout = window.setTimeout(() => setMessage(''), 2400);
    return () => window.clearTimeout(timeout);
  }, [message]);

  async function run(action: () => Promise<void>) {
    if (pending) return;
    setPending(true);
    setMessage('');
    setProblem('');
    try { await action(); }
    catch (error) { setProblem(error instanceof Error ? error.message : String(error)); }
    finally { setPending(false); }
  }

  const status = !applied ? 'loading' : applied === 'none' ? 'stopped' : !connected ? 'idle'
    : logError ? 'error' : file ? 'saving' : 'waiting';
  const separator = Math.max(file.lastIndexOf('/'), file.lastIndexOf('\\')) + 1;
  const canOverwrite = !!file && connected && draft !== 'none';
  const replace = overwrite && canOverwrite;

  async function apply(mode: string) {
    const clear = mode !== 'none' && replace;
    if (clear) {
      if (!await api.confirmLogOverwrite()) return;
      if (currentFile.current !== file) throw new Error('会话已改变，未覆盖日志。');
    }
    const path = await record(mode, !clear);
    setDraft(mode);
    setApplied(mode);
    setOverwrite(false);
    onApplied(path);
    setMessage(mode === 'none' ? '已停止自动保存，原日志已保留' : '日志设置已应用');
  }

  return <>
    <section className="prefs-section">
      <h3>日志设置</h3>
      <div className="prefs-options">
        <label className="prefs-field">日志类型
          <select value={draft} disabled={!applied || pending} onChange={e => {
            setDraft(e.target.value);
            if (e.target.value === 'none') setOverwrite(false);
          }}>
            <option value="printable">可打印输出</option>
            <option value="all">所有输出（含控制序列）</option>
            <option value="none">不自动保存</option>
          </select>
        </label>
        <label className="prefs-field">写入方式
          <select value={replace ? 'overwrite' : 'append'} disabled={!applied || draft === 'none' || pending}
            onChange={e => setOverwrite(e.target.value === 'overwrite')}>
            <option value="append">追加到日志文件</option>
            <option value="overwrite" disabled={!canOverwrite}>覆盖当前日志</option>
          </select>
        </label>
        {!applied && problem
          ? <button onClick={() => setRevision(n => n + 1)}>重试</button>
          : <button className="prefs-primary" disabled={!applied || pending}
              onClick={() => void run(() => apply(draft))}>应用</button>}
      </div>
      <SettingsHint warning={replace}>
        {draft === 'none' ? '不再保存该协议的后续输出，已经写入的日志会保留。'
          : replace ? '确认后会清空当前会话日志，其他文件不受影响。'
          : draft === 'all' ? '保留控制序列。清屏不会删除已保存的日志。'
          : '自动保存可读文本。清屏不会删除已保存的日志。'}
      </SettingsHint>
    </section>
    <section className="prefs-section">
      <div className="prefs-row">
        <h3>{file && !connected ? '上次会话日志' : '当前会话日志'}</h3>
        <span className={'prefs-status ' + status} role="status">{statusText[status]}</span>
      </div>
      <div className={'prefs-file' + (file ? '' : ' is-empty')}>
        <SettingsIcon name="file" />
        {file ? <div className="prefs-details" title={file}>
          <div className="prefs-filename">{file.slice(separator)}</div>
          <div className="prefs-folder">{file.slice(0, separator)}</div>
        </div> : <p className="prefs-sub">
          {status === 'stopped' ? '选择需要保存的日志类型并应用，即可恢复自动保存。'
            : status === 'idle' ? '连接后收到输出时，会自动保存会话日志。'
            : status === 'loading' ? '正在读取日志设置…'
            : status === 'error' ? '请检查下载目录和写入权限。'
            : '收到符合条件的输出后，将自动创建日志文件。'}
        </p>}
      </div>
      <div className="prefs-row prefs-file-actions">
        <button disabled={!file || pending} onClick={() => void run(async () => {
          await api.copyText(file);
          setMessage('已复制完整路径');
        })}><SettingsIcon name="copy" />复制路径</button>
        <button disabled={!file || pending} onClick={() => void run(async () => {
          const destination = await saveOutput();
          if (destination) setMessage('已保存到 ' + destination);
        })}><SettingsIcon name="save" />保存输出…</button>
        {(status === 'saving' || status === 'error') &&
          <button className="prefs-stop" disabled={pending} title="停止该协议的自动保存，保留原有日志"
            onClick={() => void run(() => apply('none'))}><SettingsIcon name="stop" />停止自动保存</button>}
      </div>
      {(problem || logError) && <p className="prefs-problem" role="alert">{problem || logError}</p>}
      {message && <div className="prefs-toast" role="status">{message}</div>}
    </section>
  </>;
}
