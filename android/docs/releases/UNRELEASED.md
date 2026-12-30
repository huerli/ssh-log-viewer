# 未发布变更（Log Viewer Android）

## 新增与改进

- 新增 Log Viewer Android 独立版本（Tauri v2 + 纯 Rust 原生后端 + 零构建移动端 Web UI），支持 SSH（含跳板机与主机指纹确认）、SFTP 文件浏览与归档解压、文本日志（分页/搜索/过滤/Tail/书签）、PCAP 抓包分析、SQLite 只读查表、SSH/直连 Telnet/Web Telnet 多会话终端与快捷按键/常用命令抽屉。
- 兼容导入/导出桌面端登录配置 JSON v1 与常用命令分组 JSON，支持通过 Android SAF 打开手机本地文件。
- 采用竖屏 44px / 横屏 32px 紧凑底部导航、终端深色底栏融合与一键全屏、多文档/多终端标签 `×` 关闭以及 Android 返回键逐级退回交互。
- 接入 `toolbox-updater` 与 `PackageInstaller` 应用内覆盖更新通道（`/ssh-log-viewer/android/latest.json`）以及工作区 `publish.cmd ssh-log-viewer --target android` 构建发布入口。
