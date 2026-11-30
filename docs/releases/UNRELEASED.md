# UNRELEASED

> 每次完成一个功能项、交互调整或问题修复后，立即在下方对应分组追加一条说明；版本发布时将全部内容归档到 `docs/releases/V<版本号>.md` 并重置本文件。

## 新增与改进

- （待补充）

## 问题修复

- 修复 Linux 下启用 `WEBKIT_DISABLE_COMPOSITING_MODE=1` 导致设置弹窗滚动时出现灰色残影与文字重叠重绘伪影的问题：仅保留 `WEBKIT_DISABLE_DMABUF_RENDERER=1`（保留 WebKitGTK 正常合成模式），并将设置弹窗改为顶部/底部固定、中间独立滚动的 Flex 布局。

## 升级与使用说明

- （待补充）
