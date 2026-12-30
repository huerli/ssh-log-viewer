# 未发布变更（Log Viewer Android）

## 新增与改进

- 新增 Log Viewer Android 独立版本（Tauri v2 + 纯 Rust 原生后端 + 零构建移动端 Web UI），支持 SSH（含跳板机与主机指纹确认）、SFTP 文件浏览与归档解压、文本日志（分页/搜索/过滤/Tail/书签）、PCAP 抓包分析、SQLite 只读查表、SSH/直连 Telnet/Web Telnet 多会话终端与快捷按键/常用命令抽屉。
- 兼容导入/导出桌面端登录配置 JSON v1 与常用命令分组 JSON，支持通过 Android SAF 打开手机本地文件。
- 采用竖屏 44px / 横屏 32px 紧凑底部导航、终端深色底栏融合与一键全屏、多文档/多终端标签 `×` 关闭以及 Android 返回键逐级退回交互。
- 接入 `toolbox-updater` 与 `PackageInstaller` 应用内覆盖更新通道（`/ssh-log-viewer/android/latest.json`）以及工作区 `publish.cmd ssh-log-viewer --target android` 构建发布入口。
- 构建 APK 时自动注入与 `his-sim-tools` 一致的 8 个内置 Web Telnet 节点（广铁机务/轨道车、黑石铺、成都机务/轨道车、南宁机务/轨道车、太原，仅含纯地址不含密码），并在「Web Telnet」页直接展示、登录自动记住用户名。
- 终端与日志阅读器新增双指捏合缩放（`7px–22px`）与 `A-`/`A+` 缩放提示，终端默认不折行横滑以对齐设备宽表格输出并支持一键切折行。
- 重构终端快捷栏：移除对 Telnet/Web Telnet 无效的 `Ctrl+C`、`TAB`、`ESC` 等控制键，直接平铺 6 条内置常用运维命令（`dev-get-info`、`net-link 7`、`debug gps in on`、`system config running`、`montest reboot`、`debug all off`）与本地输入历史 `↑/↓`；全站按钮新增弹性按压、径向涟漪与抽屉平滑入场动效。
