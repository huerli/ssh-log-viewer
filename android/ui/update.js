// In-app Android updater backed by shared toolbox-updater (Rust) + UpdateInstaller.kt (PackageInstaller).
export function createUpdater({ app, openSheet, closeSheet, canOffer, icon, esc, toast }) {
  const core = window.__TAURI__?.core;
  const installer = window.LvUpdates;
  const mb = (n) => (n / 1048576).toFixed(1);
  let current = null;
  let task = null;
  let phase = '';
  let lastOffered = '';
  let installTimer = 0;
  let seq = Date.now() >>> 0;
  let lastCheck = 0;
  let closed = false;

  const visible = () => !!document.querySelector('#overlay .updateSheet');
  const msg = (s) => `<p class="sheetMsg">${esc(s)}</p>`;

  function show(next, title, body, buttons = '', glyph = 'download') {
    clearTimeout(installTimer);
    phase = next;
    const mark = glyph === 'loading' ? '<span class="spin"></span>' : icon(glyph, 18);
    openSheet(
      `<span class="sheetMark">${mark}</span><span>${esc(title)}</span>`,
      body + (buttons ? `<div class="sheetActions">${buttons}</div>` : ''),
      { className: 'updateSheet', dismissable: next !== 'install', onDismiss: dismiss },
    );
  }

  function bindSheetActions() {
    document.querySelectorAll('#overlay [data-upd]').forEach((btn) => {
      btn.onclick = () => {
        const act = btn.getAttribute('data-upd');
        if (act === 'dismiss') {
          if (dismiss()) closeSheet();
        } else if (act === 'grant') {
          install(true);
        } else {
          request(true, act === 'download');
        }
      };
    });
  }

  function showAndBind(next, title, body, buttons, glyph) {
    show(next, title, body, buttons, glyph);
    bindSheetActions();
  }

  const choices = (act, label) =>
    `<button type="button" class="btnSecondary" data-upd="dismiss">稍后</button>` +
    `<button type="button" class="btnPrimary" data-upd="${act}">${esc(label)}</button>`;

  function describe() {
    const lines = String(current.notes || '')
      .split(/\r?\n/)
      .map((s) => s.trim().replace(/^[-*+]\s+/, '').replaceAll('**', ''))
      .filter((s) => s && !/^#|^>|^---/.test(s))
      .slice(0, 6);
    const size = current.size > 0 ? `<span class="muted">${mb(current.size)} MB</span>` : '';
    const notes = lines.length
      ? `<ul class="updNotes">${lines.map((s) => `<li>${esc(s)}</li>`).join('')}</ul>`
      : msg('更新将保留已保存节点、命令与书签。');
    const ver = `<div class="updVer"><b>${esc(current.current_version)} → ${esc(current.latest_version)}</b>${size}</div>`;
    showAndBind('available', '发现新版本', ver + notes, choices('download', '立即更新'));
    lastOffered = current.latest_version;
  }

  function failure(title, hint, act = 'check', label = '重试') {
    showAndBind('error', title, msg(hint), choices(act, label), 'warning');
  }

  function checking() {
    showAndBind(
      'checking',
      '正在检查更新',
      msg('正在获取安卓版本信息…'),
      `<button type="button" class="btnSecondary" style="grid-column:1/-1" data-upd="dismiss">取消</button>`,
      'loading',
    );
  }

  function updateProgress(data) {
    if (phase !== 'download') return;
    const bar = document.querySelector('#updProgress');
    if (!bar) return;
    const pct = Math.min(100, Math.max(0, Math.floor(data.percent || 0)));
    const amount = data.total
      ? `${mb(data.current || 0)} / ${mb(data.total)} MB`
      : '正在获取安装包信息…';
    const amtEl = document.querySelector('#updAmount');
    const pctEl = document.querySelector('#updPercent');
    if (amtEl) amtEl.textContent = data.retrying ? '连接中断，正在重试…' : amount;
    if (pctEl) pctEl.textContent = pct + '%';
    bar.value = pct;
  }

  async function request(manual, download = false) {
    if (closed) return;
    if (!core || !installer) {
      if (manual) toast('请在 Android 应用中检查更新');
      return;
    }
    if (task) {
      if (manual && !task.manual) {
        task.manual = true;
        checking();
      }
      return;
    }
    const version = download ? current?.latest_version : null;
    if (download && !version) return;
    const op = { id: ++seq >>> 0, manual };
    task = op;
    if (download) {
      showAndBind(
        'download',
        '正在下载 ' + version,
        `<div class="updBytes"><span id="updAmount">准备下载…</span><b id="updPercent">0%</b></div>` +
          `<progress id="updProgress" max="100" value="0"></progress>`,
        `<button type="button" class="btnSecondary" style="grid-column:1/-1" data-upd="dismiss">取消下载</button>`,
      );
    } else {
      lastCheck = Date.now();
      if (manual) checking();
    }
    try {
      const progress = new core.Channel();
      progress.onmessage = (v) => {
        if (download && task === op) updateProgress(v);
      };
      const result = await core.invoke('mobile_update', { id: op.id, version, progress });
      if (task !== op || closed) return;
      if (download) {
        install(false);
        return;
      }
      current = result;
      const available = result.status === 'available';
      app.classList.toggle('hasUpdate', available);
      if (available) {
        if (op.manual || (canOffer() && lastOffered !== result.latest_version)) describe();
      } else if (op.manual) {
        showAndBind(
          'latest',
          '已是最新版本',
          msg(`当前版本 ${result.current_version}，暂无新版本可用。`),
          `<button type="button" class="btnPrimary" style="grid-column:1/-1" data-upd="dismiss">知道了</button>`,
          'check',
        );
      }
    } catch (error) {
      if (task !== op || !op.manual || closed) return;
      if (!download) failure('无法检查更新', '请检查网络连接后重试。');
      else if (/版本|元数据|资源不存在/.test(String(error)))
        failure('安装包已变更', '请重新检查当前可用的版本。', 'check', '重新检查');
      else
        failure(
          '下载失败',
          /校验|损坏/.test(String(error)) ? '安装包未通过校验，已停止安装。' : '请检查网络和剩余空间后重试。',
          'download',
          '重新下载',
        );
    } finally {
      if (task === op) task = null;
    }
  }

  function install(grant) {
    showAndBind(
      'install',
      grant ? '等待安装授权' : '正在校验安装包',
      msg(grant ? '允许此来源后，返回应用继续安装。' : '正在核对包名、签名和版本。'),
      '',
      'loading',
    );
    installTimer = setTimeout(() => {
      if (phase === 'install') failure('尚未收到安装结果', '请按系统提示完成安装，或重新检查版本。');
    }, 120000);
    try {
      installer.install(current.latest_version, grant);
    } catch {
      failure('无法启动安装', '请重新检查更新。');
    }
  }

  function installState(status, version) {
    if (closed || !visible() || phase !== 'install' || version !== current?.latest_version) return;
    if (status === 'installing') {
      showAndBind(
        'install',
        '正在安装 ' + version,
        msg('校验已通过。如有系统提示请点更新；安装后若回到桌面，重新打开 Log Viewer 即可。'),
        '',
        'loading',
      );
      installTimer = setTimeout(() => {
        if (phase === 'install') failure('安装尚未完成', '请检查系统安装提示。');
      }, 120000);
    } else if (status === 'permission' || status === 'denied') {
      const denied = status === 'denied';
      showAndBind(
        'permission',
        denied ? '未获得安装授权' : '允许安装更新',
        msg('请在系统设置中打开“允许来自此来源的应用”，返回后自动继续安装。'),
        choices('grant', denied ? '重新授权' : '去授权'),
        'info',
      );
    } else {
      const messages = {
        invalid: '安装包的版本、包名或签名不匹配，已停止安装。',
        cancelled: '已取消系统安装，你可以稍后继续。',
        storage: '剩余空间不足，请清理后重试。',
        blocked: '系统未允许安装，请检查设备的安装限制。',
      };
      failure(
        status === 'cancelled' ? '已取消安装' : '安装未完成',
        messages[status] || '请检查安装权限和可用空间。',
        status === 'invalid' ? 'check' : 'download',
      );
    }
  }

  function automatic() {
    if (!task && !document.hidden && Date.now() - lastCheck > 30 * 60000 && canOffer()) request(false);
  }

  function cancel() {
    const active = task;
    task = null;
    if (active) core?.invoke('cancel_mobile_update', { id: active.id }).catch(() => {});
    clearTimeout(installTimer);
  }

  function dismiss() {
    if (phase === 'install') return false;
    cancel();
    if (phase === 'download') toast('已取消下载');
    phase = '';
    return true;
  }

  return {
    start() {
      if (!core || !installer) return;
      window.lvInstallState = installState;
      document.addEventListener('visibilitychange', automatic);
      const updated = installer.completedVersion();
      if (updated) {
        showAndBind(
          'done',
          '更新完成',
          msg(`已更新至 ${updated}，本机配置与书签均已保留。`),
          `<button type="button" class="btnPrimary" style="grid-column:1/-1" data-upd="dismiss">完成</button>`,
          'check',
        );
      }
      request(false);
    },
    checkManual() {
      request(true, false);
    },
    close() {
      closed = true;
      cancel();
      document.removeEventListener('visibilitychange', automatic);
      delete window.lvInstallState;
    },
  };
}
