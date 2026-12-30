# 串口多行快捷按钮验证

2026-12-30，主仓库 `fd7bb5f88f1e`，Log Viewer 基线 `3c02f2b7a0b1`。本次修改 `ui/src/TerminalPage.tsx` 的多行快捷按钮发送及取消逻辑，同步 README、使用手册和未发布说明。未更改版本号或上传更新。

## 构建

本机为 Ubuntu 24.04.5 amd64，地址 10.0.1.189。将当前项目及主仓库 shared 目录的跟踪文件同步到 10.0.1.200 的 Ubuntu 26.04.1 x86_64 隔离目录。构建前没有 dist 和 target。构建前后对照 SHA-256 清单，文件内容一致。使用以下命令全量编译前端、Rust 后端和 DEB，另在本机运行 `pnpm run build`、`cargo check --locked --offline --manifest-path src-tauri/Cargo.toml` 和 `git diff --check`。

```bash
pnpm install --frozen-lockfile
CARGO_INCREMENTAL=0 CARGO_TARGET_DIR="$PWD/../target" CARGO_BUILD_JOBS=55 pnpm tauri build --bundles deb -- --locked
```

- 构建机留存 `~/.cache/tool_box/verification/2026-12-30-buttons.sONGFrco/SSH Log Viewer_0.0.66_amd64.deb`、构建日志及源码清单。DEB 校验值为 `f8698f63e8b937757f97d2232d27dab21ce1f97e17af14925f2eacdb8e7d6185`，本机与远端一致。
- 核验包名 ssh-log-viewer、版本 0.0.66、架构 amd64、菜单名称 Log Viewer、图标和 ELF 依赖。当前有 Vite 主文件大于 500 kB 及 russh 0.54.5 未来兼容性提示。

## 收发及资源

Chromium 在命令编辑框按回车录入两行并双击，在模拟写入耗时 95 毫秒时，两次调用间隔 445.4 毫秒。分别验证 CRLF、CR、LF 和无换行，跳过空白行并保留行内及两端空格。验证快速切走切回、断开后重连、写入失败和关闭标签均不再发送余下行。Telnet 原配置未改变，关闭后事件订阅和终端实例恢复基线。

在独立 Xvfb / X11、D-Bus 和临时配置中，运行上述 DEB 中的程序。通过 UMockdev 和 PTY 模拟串口，显式设置 `WEBKIT_DISABLE_DMABUF_RENDERER=1`。使用两行普通占位文本，17 次都依次收到 `ALPHA\r` 和 `BETA\r`，间隔 352.6 至 368.1 毫秒。发送中重复点击 5 次未多发。单行仍收到 `PING\r\n`，首个会话 16 组回复的日志逐字节一致。第一行发送后断开、重连后再发送并在第一行后关闭标签，两次均未收到第二行。

下表依次记录空闲时的 RSS（KiB）、FD 和线程数。各轮有两个子进程，三个进程的 sync_file 均为 0。

| 阶段 | 主进程 | WebKit 网络 | WebKit 页面 |
| --- | --- | --- | --- |
| 预热一组 | 191824 / 42 / 27 | 49304 / 27 / 12 | 249516 / 32 / 24 |
| 再发 5 组 | 191852 / 42 / 27 | 49304 / 27 / 12 | 248512 / 32 / 24 |
| 再发 10 组（累计） | 191844 / 43 / 27 | 49432 / 27 / 11 | 249040 / 32 / 24 |
| 再发 15 组（累计） | 191852 / 43 / 26 | 49432 / 27 / 10 | 252024 / 32 / 23 |
| 断开 | 191996 / 41 / 26 | 49436 / 27 / 10 | 254600 / 32 / 23 |
| 重连后关闭标签 | 192024 / 41 / 26 | 49440 / 27 / 11 | 260660 / 32 / 23 |

未见设备句柄或回调逐次累积。断开和关闭标签后均无 PTY 句柄，退出码 0，无应用、WebKit 子进程和应用临时目录残留。

未操作现场设备。固定间隔不检测设备提示，需在空闲测试板上按响应耗时复核。没有 Windows 或 macOS 构建环境，需在相应平台全量构建 MSI 和应用包并用虚拟串口对复测。本轮未测原生 Wayland、NVIDIA 及在线升级，需在相应桌面和升级环境重复上述操作和资源采样。
