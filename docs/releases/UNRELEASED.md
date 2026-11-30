# UNRELEASED

> 每次完成一个功能项、交互调整或问题修复后，立即在下方对应分组追加一条说明；版本发布时将全部内容归档到 `docs/releases/V<版本号>.md` 并重置本文件。

## 新增与改进

- 优化下拉选择框、滚动条与设备搜索列表样式（去除 Linux WebKitGTK 原生灰色下拉背景，改用跟随主题的背景与箭头；细化滚动条并隐藏设备搜索列表的横向溢出与白色角落）。
- 优化 Web Telnet 设备/车号搜索速度：复用带连接池的 HTTP 客户端并将设备与车号明细查询改为 12 路并发请求，缩短防抖延迟。

## 问题修复

- 修复 Web Telnet 内置公钥解析失败导致新建会话崩溃、后续 SSH 和 Telnet 会话也无法打开的问题。
- 修复运行时窗口与任务栏图标缺失的问题：启动时显式设置主窗口图标并自动补全 Linux 桌面图标项。
- 修复从旧版 Electron 升级至 Tauri v2 后未自动迁移历史配置与密码的问题：首次启动时自动从旧配置目录（`ssh-log-viewer/settings.json`、`credentials.json` 与 `Local Storage/leveldb`）迁移 SSH/Telnet 开关、已保存 SSH 连接、跳板机、Telnet 直连/Web 节点、快捷命令、已下载文件记录、主题以及 `safeStorage` 加密的已保存密码（兼容 Linux Keyring `v10`/`v11`、Windows DPAPI、macOS Keychain）。
- 修复内置 Web Telnet RSA 公钥 PEM 未按 RFC 7468 每行 64 字符折行导致初始化 panic 及会话锁中毒的问题。
- 修复 Web Telnet 节点设置中粘贴带 `/#/` 或查询参数的浏览器地址时无法保存且弹窗无错误提示的问题：自动清理地址末尾片段与查询参数，并在设置弹窗内直接显示错误提示。

## 升级与使用说明

- （待补充）
