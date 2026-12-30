# Log Viewer · Android 端

Android 端采用 **Tauri v2 + 纯 Rust 原生后端 + 零构建原生 Web UI（HTML/CSS/ES Module）**，直接复用桌面端 `src-tauri/src/` 中的日志索引、SFTP、归档解压、SQLite 只读查询、PCAP 抓包分析、直连 Telnet 与 Web Telnet 核心引擎，独立编译与签名。

## 核心能力

- **连接与协议**：支持 SSH（含跳板机、密码/私钥 PEM、主机指纹 Bottom Sheet 核验）、直连 Telnet（含空闲保活）、Web Telnet（平台登录、设备搜索、WebSocket 终端与每 40 秒保活发送）。支持直接导入桌面端导出的 `ssh-log-viewer-connection-config` JSON 配置（不含明文密码）。
- **远程 SFTP 与本地文件**：支持远程目录浏览、路径收藏、文件名通配符过滤、远程跨文件搜索、归档一键下载解压（`.gz/.tar.gz/.tgz/.zip/.tar`），以及通过 Android 系统文件选择器（SAF）打开手机本地文件。
- **多格式阅读器**：支持多文档标签切换与一键关闭（释放索引与轮询），覆盖文本日志（分页、全文/正则搜索与过滤、实时 Follow Tail、书签、换行、字号调节）、PCAP/PCAPNG 抓包（统计摘要、协议/异常筛选、分层与 Hex 详情）、SQLite 数据库只读查表与筛选。
- **移动端交互终端**：支持 SSH / Telnet / Web Telnet 多会话标签与关闭、ANSI 彩色输出、快捷按键栏（`Ctrl+C`/`TAB`/`ESC`/方向键等）、快捷命令分组（兼容导入桌面端命令 JSON 与 `{{变量}}` 填充）、一键全屏隐藏底栏、保存终端会话日志。
- **紧凑导航与返回交互**：竖屏 44px 紧凑底栏、横屏 32px 单行超薄底栏、终端页深色底栏融合；支持 Android 返回键逐级关闭弹窗、退出全屏/筛选/阅读器与回到首页。
- **应用内独立更新通道**：接入共享 `toolbox-updater` 与 `UpdateInstaller.kt`，从 `https://64.81.112.231:9443/ssh-log-viewer/android/latest.json` 检查、校验 SHA-256 与签名并调用系统 `PackageInstaller` 覆盖升级。
- **首版说明**：物理串口（桌面 COM/ttyUSB）与 SSH Agent 仅桌面端提供；登录密码默认仅限当前会话使用，不落盘明文。

## 本地构建通用测试包

在 `ssh-log-viewer` 根目录执行（需配置 `ANDROID_HOME`、`NDK_HOME`、`JAVA_HOME` 及 `aarch64-linux-android`、`armv7-linux-androideabi`、`x86_64-linux-android` Rust targets）：

```sh
pnpm install --frozen-lockfile
node android/build.mjs
```

也可在工作区根目录通过统一发布器构建或发布：

```bat
publish.cmd ssh-log-viewer --target android --build-only --clean
publish.cmd ssh-log-viewer --target android --skip-build --dry-run
publish.cmd ssh-log-viewer --target android --skip-build
```

打包输出：`android/dist/ssh-log-viewer-<版本号>-android-test.apk`。测试签名身份保存在 `~/.android/log-viewer-mobile-test/`，不进入版本库。
