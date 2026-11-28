# UNRELEASED

> 每次完成一个功能项、交互调整或问题修复后，立即在下方对应分组追加一条说明；版本发布时将全部内容归档到 `docs/releases/V<版本号>.md` 并重置本文件。

## 新增与改进

- 全面迁移为纯 Rust + Tauri v2 桌面架构（`src-tauri/` + `src/tauriBridge.ts`），移除 Electron、Node 后端及全部历史测试目录，保留 100% `window.viewer` 前端能力与多会话标签体验。
- 基于纯 Rust `russh` + `russh-sftp` 实现 SSH/SFTP、跳板机转发、反向 SSH 隧道清理、交互式 SSH 终端；基于 `rusqlite`、`flate2`/`tar`/`zip`、`tokio-tungstenite` 与共享 `toolbox-updater` 实现 SQLite/PCAP 查看、归档解压、Direct/Web Telnet 及在线更新。

## 问题修复

- 修复 Windows 启动脚本的命令解析错误。
- 修复切换颜色主题后配色未生效的问题，所有会话标签页同步使用选中的主题。
- 本地构建的 SSH Log Viewer 正在运行时，启动脚本会提示先关闭窗口，避免 Cargo 因程序文件被占用而构建失败。

## 升级与使用说明

- 启动方式改为 `.\start.cmd`（Windows）或 `./start.sh`（Linux / macOS），自动构建前端与 Release Tauri 桌面程序；打包与发布统一使用工作区根目录 `publish-gui.cmd` / `publish.cmd`。

## 编译效率

- 本地启动使用支持增量编译的快速 Release 配置，减少反复编译的等待。
- 共享 sccache 编译缓存，减少各工具重复编译公共依赖。
- 开发构建保留行号调试信息，Windows x64 使用 LLD 链接器。
- 桌面构建省去未使用的静态库和动态库产物。

- 统一 Windows 安装包为 MSI（.msi），Linux 安装包为 DEB（.deb）。
