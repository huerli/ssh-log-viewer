# Log Viewer Android 验证记录

## 2026-12-30 安卓独立通道上线 V0.1.3

基于 `ssh-log-viewer` `2d0083a` 新增终端快捷命令**双行分类标签直切**（默认分为「设备查询」「调试控制」「系统维护」3 组与「全部」视图，老版本升级自动拆分迁移并保留已有自定义命令，在 `⚡ 管理` 中支持新建/重命名/删除分类与跨分类移动命令）及**高危命令居中二次确认**（内置 `montest reboot` 默认开启并标红 `⚠` 警示，点击发送时屏幕居中弹出紧凑确认卡片，支持单命令自定义开关与手动输入高危关键词拦截开关）。版本号递增至 `0.1.3`（`versionCode=1003`），归档 `android/docs/releases/V0.1.3.md`。

- **构建与核验**：`node release-publisher/publish.mjs ssh-log-viewer --target android --build-only --clean`，干净隔离产出 `ssh-log-viewer/android/dist/ssh-log-viewer-0.1.3-android-test.apk`（`38,201,736` 字节，SHA-256 `63740cbdaf52c1a7c0b03e3a046dc7b52f55bdee0fa0a81d23ce18294be7de67`），签名证书 SHA-256 `40609441cdbc3d18d915e1835f623a6222d387ecc4c50edae80ae40d5c9501cc`（支持直接覆盖升级），`aapt2`、`apksigner`（v2/v3）、`zipalign -c -P 16 4` 与 `raw/lv_web_nodes`（8 个内置节点）逐字节校验通过。
- **端到端与资源泄漏验证**：Windows Edge 无头触屏模式 + CDP 实测验证 `V0.1.2` 单分组老数据自动拆分迁移（`设备查询:3 / 调试控制:2 / 系统维护:1 / 自定义:1`）并回填 `montest reboot` 确认标记、双行分类标签切换与持久化、新建/重命名/删除分类、屏幕居中二次确认弹窗（`modalCenterY=422 / viewportCenterY=422`）取消不发送与确认发送、手动高危词拦截开关与显式关闭持久化；36 轮连续分类切换 + 居中确认取消 + `⚡ 管理` 编辑循环后强制 GC 采样：`Nodes=175→175→175→175`、`JSEventListeners=26→26→26→26`、`JSHeapUsedSize=722→746→750→750 KiB`，无泄漏（临时验证脚本已在测后清理）。
- **公网发布与激活**：`node release-publisher/publish.mjs ssh-log-viewer --target android --skip-build`，远端合并校验 SHA-256 通过并原子激活 `V0.1.3`；公网校验 `https://64.81.112.231:9443/ssh-log-viewer/android/latest.json` 返回 `V0.1.3`（3 个资源）。

---

## 2026-12-30 安卓独立通道上线 V0.1.2

基于 `ssh-log-viewer` `61b6374` 精简终端顶部为单行标签栏 + `⋯` 更多抽屉、新增 SSH / Telnet / Web Telnet 原地重连与断线横幅、新增按协议独立的本地回显开关，并在 `MainActivity.kt` 中基于 Android KeyStore（`AES/GCM/NoPadding` 256 位密钥）新增 SSH / 跳板机 / Web 密码加密保存能力。版本号递增至 `0.1.2`（`versionCode=1002`），归档 `android/docs/releases/V0.1.2.md`。

- **构建与核验**：`node release-publisher/publish.mjs ssh-log-viewer --target android --build-only --clean`，干净隔离产出 `ssh-log-viewer/android/dist/ssh-log-viewer-0.1.2-android-test.apk`（`38,197,640` 字节，SHA-256 `e8c1abe69604046be904f761959367eb2f9a7fd950089209ff456d195b35a734`），签名证书 SHA-256 `40609441cdbc3d18d915e1835f623a6222d387ecc4c50edae80ae40d5c9501cc`（支持直接覆盖升级），`aapt2`、`apksigner`（v2/v3）、`zipalign -c -P 16 4` 与 `raw/lv_web_nodes`（8 个内置节点）逐字节校验通过。
- **端到端与资源泄漏验证**：Chromium 触屏实测验证 SSH/Web 密码加密保存与一键自动登录、`localStorage` 零明文泄露、终端单行顶栏无冗余按钮、本地回显开关生效、断开横幅与原地重连保留历史输出；36 轮连续 `⋯` 菜单/开关循环后强制 GC 采样稳定在 `Nodes=167`、`JSEventListeners=24`、`JSHeapUsedSize=1051 KiB`，无泄漏。
- **公网发布与激活**：`node release-publisher/publish.mjs ssh-log-viewer --target android --skip-build`，远端合并校验 SHA-256 通过并原子激活 `V0.1.2`；公网校验 `https://64.81.112.231:9443/ssh-log-viewer/android/latest.json` 返回 `V0.1.2`（3 个资源）。

---

## 2026-12-30 安卓独立通道首次上线 V0.1.1

基于 `ssh-log-viewer` `9c37587` 将 Android 版本递增至 `0.1.1`（`versionCode=1001`，供手机端已装 `0.1.0` 直接应用内拉取升级），归档 `android/docs/releases/V0.1.1.md` 并重置 `UNRELEASED.md`。

- **构建与核验**：执行 `node release-publisher/publish.mjs ssh-log-viewer --target android --build-only --clean`，从干净隔离目录构建并核验 `ssh-log-viewer/android/dist/ssh-log-viewer-0.1.1-android-test.apk`（`38,197,640` 字节，SHA-256 `8c057894ea9538febc2d47fc32e2b74d48f3ee3e18fe3f41364d995ddfdfc29b`），沿用同一签名证书（SHA-256 `40609441cdbc3d18d915e1835f623a6222d387ecc4c50edae80ae40d5c9501cc`），`aapt2`、`apksigner`（v2/v3）、`zipalign -c -P 16 4` 与 `raw/lv_web_nodes`（8 个内置 Web 节点）逐字节校验全部通过。
- **公网发布与激活**：执行 `node release-publisher/publish.mjs ssh-log-viewer --target android --skip-build`，远端合并校验 SHA-256 通过并原子激活 `V0.1.1`。
  - 更新清单：`https://64.81.112.231:9443/ssh-log-viewer/android/latest.json`（HTTP 200，`tag_name=V0.1.1`，3 个资源）
  - APK 直链：`https://64.81.112.231:9443/ssh-log-viewer/android/releases/V0.1.1/ssh-log-viewer-0.1.1-android-universal.apk`（Range `bytes=0-15` 返回 HTTP 206 `bytes 0-15/38197640`）

---

## 2026-12-30 V0.1.0 迭代验证（内置 Web 节点 / 终端缩放 / 实用命令栏 / 按钮动效）

在首版 `0815948` 基础上新增 8 个内置预置 Web Telnet 节点（`node-presets.mjs` + `raw/lv_web_nodes`）、6 条内置运维命令、终端/日志双指捏合缩放与默认不折行横滑、移除 Telnet/Web Telnet 无效控制键（含 `Ctrl+C`）并新增本地输入历史 `↑/↓`，以及全站纯 CSS 按钮按压与涟漪动效。

### 干净构建与包校验

- **命令**：`node release-publisher/publish.mjs ssh-log-viewer --target android --build-only --clean` 与 `--skip-build --dry-run`
- **产物**：`ssh-log-viewer/android/dist/ssh-log-viewer-0.1.0-android-test.apk`
  - 体积：`38,189,448` 字节
  - SHA-256：`a84a0a0bba2d3cada091707bd673081bb1cc1e83207ba61e4834664bf2bce725`
  - 签名证书 SHA-256：`40609441cdbc3d18d915e1835f623a6222d387ecc4c50edae80ae40d5c9501cc`（与首版一致，支持直接覆盖安装），v2/v3 签名与 `zipalign -c -P 16 4` 通过。
  - 资源核验：`verifyApk` 从签名后 APK 解包校验 `raw/lv_web_nodes` 与 8 个内置节点名单逐字节一致，不含任何账号与密码。
- **Chromium 触屏实测与资源泄漏检查**：
  - 确认 8 个内置 Web 节点展示、登录自动记住用户名且 `passwordPersisted === false`。
  - 确认 Web Telnet 终端快捷栏不含 `Ctrl+C / TAB / ESC`，平铺内置命令；默认不折行（`defaultNoWrap: true`）并支持 `A-/A+` 与双指缩放、本地输入历史 `↑/↓` 回溯、按钮按压动效生效。
  - 36 轮连续终端缩放/折行/快捷命令抽屉循环后强制 GC 采样：`Nodes=195→195→195`，`JSEventListeners=30→30→30`，`JSHeapUsedSize=1035→1035→1035 KiB`，零泄漏。

---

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
