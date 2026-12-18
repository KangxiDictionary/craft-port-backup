# Prism Launcher 功能差距与 GNOME 适配记录

## 对照范围

- Prism Launcher 仓库：`PrismLauncher/PrismLauncher`
- 对照提交：`ca9f06ffbd768a261913b4b8791a84550c901584`
- Craft Port 基线：`03c3e00`（上下文拖拽提示）
- 目标不是复制 Prism 的 Qt 界面，而是在保留 Craft Port 单窗口、GTK 4 和 libadwaita 风格的前提下补齐高价值功能。

## 功能对照

| 功能 | Prism Launcher | Craft Port 基线 | 当前处理 |
| --- | --- | --- | --- |
| 多实例与启动器配置 | 有 | 已有 | 保持 |
| 模组、整合包与在线下载 | 有 | 已有 | 保持 |
| 资源包、光影、世界、投影 | 有 | 已有 | 保持 |
| 截图缩略图与目录管理 | 有独立页面 | 仅能打开目录 | **本次补齐网格画廊与 PNG 导入** |
| 实例备注 | 有独立页面 | 无 | 后续高优先级候选 |
| 多份/历史日志 | 有 | 单日志视图 | 后续高优先级候选 |
| 数据包管理 | 有 | 无 | 需要按世界维度设计，后续候选 |
| 服务器管理 | 有 | 无 | 后续候选 |
| 版本组件管理 | 有 | 启动时固定版本配置 | 后续候选 |
| 皮肤管理与预览 | 有 | 仅显示账号头像 | 后续候选 |
| 游戏选项编辑 | 有 | 无 | 后续候选 |
| 世界/服务器快捷方式 | 有 | 无 | 后续候选 |
| 截图复制、重命名、删除、上传 | 有 | 无 | 画廊后续迭代；上传不列为默认需求 |

## 截图画廊的 GNOME 设计取舍

- 使用 `GtkGridView` 显示独立缩略图，按最近修改时间排序，遵循 GNOME 网格视图关于内容和排序的建议。
- 使用 `AdwStatusPage` 展示空目录与加载失败，并在空状态直接提供“打开截图文件夹”操作。
- 单击和键盘激活均可打开图片；拖放不是唯一导入途径，目录操作和刷新始终可见。
- 工具提示只提供完整路径等补充信息，不承载必要操作。
- PNG 导入不覆盖同名文件；扫描、排序和重复文件处理具有独立单元测试。
- 不复制 Prism 的右侧 Qt 工具栏，也不默认引入依赖第三方图床的上传流程。

## 对应的 GNOME HIG 资料

- [Grid Views](https://developer.gnome.org/hig/patterns/containers/grid-views.html)：独立缩略图、按用户价值排序、减少视觉干扰并适配窗口宽度。
- [Placeholder Pages](https://developer.gnome.org/hig/patterns/feedback/placeholders.html)：空状态提供标题、说明和相关操作，符号式占位页保持克制。
- [Pointer & Touch](https://developer.gnome.org/hig/guidelines/pointer-touch.html)：操作需支持不同指针设备与键盘，不能只依赖 hover 或特定设备。
- [Tooltips](https://developer.gnome.org/hig/patterns/feedback/tooltips.html)：工具提示应简短、补充信息，不能承载必要信息。

## 后续优先级建议

1. **高价值、低耦合**：实例备注、历史日志、截图复制/删除/重命名。
2. **需要明确数据模型**：按世界管理数据包、版本组件管理、游戏选项编辑。
3. **需要较大新流程**：服务器管理、皮肤管理、世界与服务器快捷方式。

每一项都应继续遵循单窗口、清晰空状态、键盘可达、非阻塞任务和中英文一致反馈，而不是按 Prism 的功能清单机械堆叠控件。
