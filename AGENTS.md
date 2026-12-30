# Log Viewer 项目约定

本文件遵循工作区根目录 `../AGENTS.md` 统一工程规范，并保留本项目的提交与打包约定。

## 1. 技术架构

- 纯 **Rust + Tauri v2** 桌面架构：后端位于 `src-tauri/`（基于 `russh` + `russh-sftp`、`rusqlite`、`flate2`/`tar`/`zip`、`tokio-tungstenite`、共享 `shared/toolbox-updater`），前端为 React + Vite + TypeScript（`src/`，通过 `src/tauriBridge.ts` 挂载 `window.viewer`）。
- 零 Electron / Node 运行时依赖，单二进制启动，跨平台支持 Windows / Linux / macOS。
- SSH 目标、跳板机、直连 Telnet、Web Telnet 和物理串口的节点配置统一使用 `ui/src/NodeEditor.tsx`。侧栏连接下拉框只用于选择已保存的节点，用户通过各连接区的「设置」新增节点。新增和编辑共用草稿、校验反馈及保存、取消、删除操作。协议适配层负责专用字段和持久化。
- 更名后仍沿用 `ssh-log-viewer` 的可执行文件名、发布标识、更新通道和 MSI 升级码。Tauri 用 Linux 的 `productName` 派生 DEB 包名及桌面文件名，因此仅在 Linux 平台配置中保留旧值，应用菜单名称由 `src-tauri/log-viewer.desktop.hbs` 指定。

## 2. 逐项记录与版本发布说明规范（强制）

**每调整一个项点（新增功能、终端/日志交互优化、连接或传输缺陷修复等），都必须立即写入 `docs/releases/UNRELEASED.md`；发布版本时统一汇总归档为 `docs/releases/V<版本号>.md` 并重置 `UNRELEASED.md`。**

- 开发阶段：每完成一项改动，在提交前向 `docs/releases/UNRELEASED.md` 追加面向使用者的变更记录。
- 发版阶段：通过根目录 `..\publish-gui.cmd` 或 `..\publish.cmd ssh-log-viewer` 递增版本号、归档 `docs/releases/V<版本号>.md`、重置 `UNRELEASED.md` 并上传至 `https://64.81.112.231:9443/ssh-log-viewer/latest.json`。

## 3. 单元测试代码不留在项目中（强制）

- 新增功能或修复缺陷时，严禁在项目目录中新增或保留单元测试文件（`test/`、`tests/`、`*.test.*`）或在生产 Rust 源码中留存 `#[cfg(test)]` 模块；如需运行验证测试，请在临时目录执行后立即清理。

## 4. 代码提交约定

每次修改或更新代码后，必须进行 Git 提交（`git commit`），无需再次请求提交确认。

- 提交前核对变更文件（含 `docs/releases/UNRELEASED.md` 或 `docs/releases/V<版本号>.md`），使用 Conventional Commits 风格（`feat:`、`fix:`、`docs:`）。
- 除非用户明确要求仅保留在本地，提交后按「先子后父」顺序立即执行 `git push` 并同步更新推送工作区根目录的子模块指针。

## 5. 打包、启动与编译校验

- 启动应用：`.\start.cmd`（Windows）/ `./start.sh`（Linux / macOS）
- 前端构建校验：`pnpm run build`
- Rust 后端编译校验：`cargo check --manifest-path src-tauri/Cargo.toml`
- 统一多平台打包上传：使用工作区根目录 `..\publish-gui.cmd` 或 `..\publish.cmd ssh-log-viewer`
