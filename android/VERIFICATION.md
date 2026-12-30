# Log Viewer Android 验证记录

## 2026-12-30 首个通用版本 V0.1.0

基于 `ssh-log-viewer` 主线 `581d45a1da6e` 与工作区 `8229a9942f6d` 参考 `his-sim-tools/android` 架构新增 `ssh-log-viewer/android/` 独立 Tauri v2 移动端工程，并接入工作区统一发布器 `--target android` 通道。本次仅本地构建、核验与演练，未上传公开版本。

### 构建与交付物核验

- **构建主机与工具链**：Windows 10 x64，Node.js 25.5.0、pnpm 11.25.0、Corretto JDK 17、Android SDK 37.0（Build Tools 37.0.0）、Android NDK `28.2.13676358`、Rust stable（`aarch64-linux-android`、`armv7-linux-androideabi`、`x86_64-linux-android`）。
- **干净隔离全量构建命令**：
  `node release-publisher/publish.mjs ssh-log-viewer --target android --build-only --clean`
  在独立临时目录仅复制受控源码、执行 `pnpm install --frozen-lockfile` 与 `node android/build.mjs`，生成全新的 Tauri Android 工程与 Cargo Release 产物。
- **交付产物**：`ssh-log-viewer/android/dist/ssh-log-viewer-0.1.0-android-test.apk`
  - 体积：`38,173,007` 字节
  - SHA-256：`bc30efa619f9fd239b724954eb76163b2aea29a7acc4aaf51f8a82a99ba30c05`
  - 包名与版本：`com.teee.sshlogviewer.mobile`，`versionCode=1000`，`versionName=0.1.0`，`minSdkVersion=24`，`targetSdkVersion=37`，`application-label='Log Viewer'`
  - 权限核对：`INTERNET`、`ACCESS_LOCAL_NETWORK`、`REQUEST_INSTALL_PACKAGES`、`UPDATE_PACKAGES_WITHOUT_USER_ACTION`
  - 架构与 16KB 页对齐核验：`aapt2 dump badging` 确认包含 `arm64-v8a`、`armeabi-v7a`、`x86_64`；`llvm-readelf -lW` 核对 `arm64-v8a` 与 `x86_64` 的全部 `LOAD` 段对齐均为 `0x4000`（16KB），`armeabi-v7a` 为 `0x1000`。
  - 签名与对齐：`apksigner verify --verbose --print-certs` 验证 v2/v3 签名通过（单签名证书 SHA-256 `40609441cdbc3d18d915e1835f623a6222d387ecc4c50edae80ae40d5c9501cc`）；`zipalign -c -P 16 4` 通过。
- **静态与回归检查**：
  - `node --check` 全部移动端 JS 模块（`build.mjs`、`publish.mjs`、`ui/{app,icons,storage,update}.js`）及 `release-publisher/{publish,gui/server}.mjs` 均通过。
  - `cargo check --manifest-path ssh-log-viewer/android/src-tauri/Cargo.toml --target aarch64-linux-android` 0 错误、0 警告通过。
  - 桌面端回归：`pnpm --dir ssh-log-viewer run build && cargo check --manifest-path ssh-log-viewer/src-tauri/Cargo.toml` 通过。
  - 发布通道演练：`node release-publisher/publish.mjs ssh-log-viewer --target android --skip-build --dry-run` 通过，生成 `/ssh-log-viewer/android/latest.json` 清单及分包校验元数据。

### 资源泄漏检查

- **后端生命周期审计**：
  - SSH 会话与跳板机（`ssh_mobile.rs`）：断开或重连前先取消上一次连接标志、清理 `HostKeyHub` 全部挂起 `oneshot::Sender`、关闭 SFTP 与目标/跳板 `russh::Handle` 并回收关联 SSH PTY 终端。
  - 多文档与缓存（`lib.rs`）：文档数上限 12，单文档关闭（`doc_close`）与全部关闭（`doc_close_all`）立即置位取消标志、中止 `follow_abort` 轮询任务、释放索引/PCAP 缓冲并删除 `temp_owned` 临时下载文件；`doc_clear_cache` 先关闭全部文档再清缓存目录。
  - 多终端会话（`lib.rs`）：会话上限 8，单会话关闭（`term_close`）与全部关闭（`term_close_all`）立即向 SSH PTY 发送关闭并 `abort()` 读循环，同步中止 `TelnetClient` / `WebTelnetClient` 异步任务；会话内存日志缓冲上限 1.5M 字符，超出自动裁剪头部。
  - Android 原生层（`MainActivity.kt` / `UpdateInstaller.kt`）：`onDestroy()` 注销 `LvAndroid` 与 `LvUpdates` `JavascriptInterface` 并清空对 `WebView` 的引用。
- **前端触屏浏览器实测（Windows Edge 无头触屏模式 + CDP GC 采样）**：
  - 布局核验：竖屏（390×844）底栏高度 `44px`；横屏（812×375）自动切换单行紧凑底栏高度 `32px`；无任何未捕获 `pageerror`。
  - 泄漏采样场景：预热 3 轮后连续执行 3 组、每组 12 轮（共 36 轮）完整循环（切文件页 → 本机缓存 → 打开日志文档 → 彻底关闭文档 → 切终端页 → 全屏隐藏底栏 → `window.lvBack()` 恢复 → 切设置页 → 切换深浅主题 → 切连接页 → 打开/关闭新增节点抽屉）。每组结束强制触发 V8/Blink GC 后采样：
    - 预热基线：`Nodes=167`，`JSEventListeners=19`，`JSHeapUsedSize=963 KiB`
    - 第 12 轮：`Nodes=167`，`JSEventListeners=19`，`JSHeapUsedSize=1040 KiB`
    - 第 24 轮：`Nodes=167`，`JSEventListeners=19`，`JSHeapUsedSize=1044 KiB`
    - 第 36 轮：`Nodes=167`，`JSEventListeners=19`，`JSHeapUsedSize=1046 KiB`
  - 结论：DOM 节点数与事件监听器数全程恒定无增长，JS 堆稳定收敛；临时验证脚本已在测后清理，未留存仓库。

### 未覆盖项与补测步骤

- 本次未在 ARM64 实体手机或在线生产 SSH / Telnet / Web Telnet 节点上进行现场联调，未在真机上执行 `PackageInstaller` 跨版本覆盖升级实测。
- **补测步骤**：将 `ssh-log-viewer/android/dist/ssh-log-viewer-0.1.0-android-test.apk` 安装至 Android 10–17 实机，依次验证：① 导入桌面端 JSON 配置；② 连接可达的 SSH（含跳板机）并核对主机指纹确认抽屉、SFTP 浏览/解压/Follow Tail、PCAP/SQLite 查看；③ 连接直连 Telnet 与 Web Telnet（含 40s 保活与快捷命令 `{{变量}}`）；④ 竖屏/横屏旋转、终端全屏与系统返回键逐级退出；⑤ 后续发布更高版本后验证应用内自动下载、签名核验与覆盖升级。
