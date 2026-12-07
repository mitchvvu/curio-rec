# Curio Rec（Craft 生态录屏分支）整体方案文档

> 目标：基于 FilmCraft 引擎打造 Craft 家族原生录屏工具，具备 Recordly 风格的录屏交互、自动缩放跟随、光标叠加能力；与 FilmCraft 完全互通，同时方便跟随上游持续同步更新。

## 1. 项目定位

Craft 套装（FilmCraft / SoundCraft / PhotoCraft 等）目前**没有内置屏幕录制模块**，仅支持导入已有视频素材。
本项目：以 FilmCraft 为后端引擎，在独立目录中保持上游可同步，在其上新增录屏数据源、录屏效果与 Tauri UI，形成一个同引擎、同工程格式、同效果体系的录屏工具。

- 产品形态：录屏优先的编辑器，支持一键录制、智能跟随缩放、光标 overlay；也可切换为完整剪辑模式，复用 FilmCraft 全部剪辑、调色、编码能力
- 互通承诺：录制产出的 `.fcproj` 工程文件可以直接用原版 FilmCraft 打开继续编辑
- 许可证：本项目新增代码采用 MIT / Apache-2.0，不复制 Recordly（AGPL-3.0）源码，只参考交互思路

## 2. 仓库结构（与最初方案的重要差异）

最初方案把电影引擎和新增代码混在同一个 workspace 中。为了让上游同步不产生冲突，现在改为**目录级隔离**：

```
curio-rec/
├─ engine/                       # 【上游镜像】FilmCraft 完整仓库（独立 git 检出，可单独 pull）
│  ├─ crates/project             #   文档模型：Project / Sequence / TrackItem / Effect
│  ├─ crates/time                #   时间码与 Tick
│  ├─ crates/media               #   媒体探测、图像序列
│  ├─ crates/format              #   .fcproj 信封、schema 版本、迁移
│  ├─ crates/engine              #   引擎 façade（Session / 命令注册表）
│  ├─ crates/render              #   CPU 参考渲染
│  ├─ crates/gpu                 #   wgpu 合成器
│  └─ ...                        #   其余上游 crate 原样保留
├─ crates/
│  ├─ curiorec-capture           # 【新增】屏幕/窗口枚举、帧捕获、光标采样、录制元数据
│  ├─ curiorec-effects           # 【新增】自动缩放/平移算法、光标叠加求值
│  └─ curiorec-adapter           # 【新增】录制数据 → FilmCraft 工程（唯一接触引擎类型的适配层）
├─ src-tauri/                    # 【新增】Tauri 2 桌面壳：命令、窗口、状态管理
│  └─ src/commands.rs            #   录制会话、素材库、工程重建、系统文件夹
├─ src/                          # 【新增】React + TypeScript 业务界面
│  ├─ views/RecordView           #   录制台：屏幕/窗口选择、参数、录制 HUD
│  ├─ views/LibraryView          #   素材库
│  ├─ views/EditorView           #   编辑器：预览、时间线、效果检查器
│  ├─ i18n/                      #   独立语言文件（en.ts / zh.ts）与切换上下文
│  ├─ theme.tsx                  #   深色 / 浅色 / 跟随系统
│  ├─ views/editor/ExportDialog  #   导出格式选择与进度
│  └─ lib/api.ts                 #   Tauri invoke 封装与类型
├─ docs/CurioRec.md              # 本文件
└─ Cargo.toml                    # 外层 workspace（engine 被 exclude）
```

### 为什么 engine 单独一个文件夹

- `engine/` 保留 FilmCraft 自己的 `.git`，与上游同源，更新只需在目录内操作，不会污染本项目提交历史
- 外层 `Cargo.toml` 用 `exclude = ["engine"]`，通过 path 依赖只取需要的上游 crate；`engine` 自身仍是完整可独立构建的上游仓库
- 所有上游类型引用集中在 `curiorec-adapter`，上游发生 breaking change 时只需改适配层

### 同步上游

```bash
# engine 是 origin = https://github.com/storytold/filmcraft.git 的独立检出
git -C engine pull --ff-only

# 回到外层项目，检查适配层是否需要跟进
cargo check -p curiorec-adapter
```

分支策略仍然可用：外层仓库维护 `upstream-tip`（只放 engine 指针/说明）与 `curiorec-flavor`（主开发分支）。本仓库当前不强制初始化 git，首次提交前可自行选择 subtree 或 submodule 方案。

## 3. 后端模块

### 3.1 curiorec-capture（素材源与录制）

- `sources`：用 `xcap` 枚举显示器和可见窗口，显示器带缩略图；`resolve_source` 把 `monitor:<id>` / `window:<id>` 解析为可捕获句柄
- `recorder`：显示器走平台帧流（Windows DXGI Desktop Duplication，其他平台由 xcap 选择 WGC / PipeWire），窗口暂时走轮询捕获；帧经 `fast_image_resize` 缩放到最大宽度 1920，再由 `jpeg-encoder` 写 JPEG（`frames/frame_000000.jpg`）
- **恒定帧率**：采集管道跟不上时用上一帧复制填充缺失槽位，保证工程时长与真实时长一致
- `cursor`：Windows 下通过 `GetCursorPos` + `GetAsyncKeyState` 采样指针位置与按键，归一化到捕获区域（0..1）；其他平台先只录画面
- `meta.json`：录制结束后落盘，包含帧索引、光标轨迹、自动缩放与光标叠加配置、工程路径
- 目录结构：`<app_data>/recordings/<id>/{meta.json, preview.jpg, frames/, curiorec.json, CurioRec-<id>.fcproj}`

性能提示：JPEG 缩放/编码依赖优化编译。`npm run tauri dev` 的 debug 构建录制速度很慢，真实录制请用 `npm run dev:release`；正式打包默认就是 release。

后续扩展点：音频采集（cpal/WASAPI）、区域录制、硬件编码/并行编码、窗口级帧流、录制中热改效果参数。

### 3.2 curiorec-effects（录屏原生效果）

**AutoZoomPan**

- 输入：归一化光标轨迹（坐标 + 按键 + 时间）
- 行为：按空闲间隔切分活动段；点击位置加权求焦点；长时间段按时长与点击再切窗；焦点按 padding 限制在画面内
- 输出：`ZoomSegment { startMs, endMs, centerX, centerY, zoom }`
- 播放求值：`camera_at` 使用 smoothstep 完成进入/退出缓动；预览、时间线和工程导出共用同一份数据

**CursorOverlay**

- 输入：同一份光标轨迹
- 输出：`CursorState { x, y, visible, clickStrength }`
- 支持平滑插值、空闲隐藏、点击脉冲；渲染由前端 Canvas/CSS 完成

### 3.3 curiorec-adapter（引擎桥接）

- 把一次录制构造成上游 `filmcraft_project::Project`：
  - 1 个图像序列媒体项（`MediaKind::ImageSequence`，指向 `frames/frame_000000.jpg`，FilmCraft 会按编号自动列出整段序列）
  - 1 个序列 + 1 条视频轨 + 1 个时间线片段
  - 自动缩放转换为 **Motion 效果的 Scale / Position 关键帧**（`AutoBezier` 插值）
- 用上游 `filmcraft_format::encode` 写成标准 `.fcproj`；原版 FilmCraft 可直接打开、播放、继续调色与剪辑
- 光标轨迹保存在同目录 `meta.json`；录屏配置同时写入 `curiorec.json` 与媒体项的 Project 元数据，供 CurioRec 编辑器回读

> 说明：上游 FilmCraft 的 Effect 注册表是编译期静态数据，没有 `register_effect` 公开接口。当前用 Motion 关键帧承载缩放，是零侵入且立即可互通的方案；光标叠加属于 CurioRec 自己的预览/合成层。后续若要把光标变成上游一等效果，需要向上游提交扩展或维护一个小的引擎补丁（属于阶段 6）。

## 4. UI 层：Tauri + React

### src-tauri

- Tauri 2，无边框窗口 + 自定义标题栏
- 状态：`AppState { recorder: Mutex<Option<Recorder>>, recordings_dir }`
- 命令：
  - `list_capture_sources` / `start_recording` / `recording_status` / `stop_recording`
  - `list_recordings` / `get_recording` / `delete_recording`
  - `update_recording_effects`（保存效果配置并重建工程）
  - `update_recording_trim`（裁剪入点/出点，重建工程）
  - `update_recording_zoom_segments`（手动增删改缩放块，重建工程）
  - `start_export` / `export_status`（MP4 / MOV / GIF / OTIO / fcproj，带进度）
  - `app_info` / `reveal_in_folder`
- 通过 asset protocol 安全暴露录制目录，预览直接用本地帧文件，不把整段视频塞进 IPC

### src（React）

- **录制台**：屏幕/窗口切换、缩略图选择、帧率、光标轨道、自动缩放强度、光标叠加开关、实时 HUD 与帧计数
- **素材库**：封面、时长、分辨率、打开编辑器、定位文件夹、删除
- **编辑器**：播放/暂停（空格）、时间线拖动、缩放窗口可视化、光标点击点、实时预览（CSS transform 复现缩放、光标叠加）
- **简单裁剪**：画面片段两端有橙色把手，拖动即设入点/出点；检查器提供“在播放头设入点/出点/重置裁剪”
- **缩放块编辑**：时间线上拖动块主体移动、拖左右边缘改起止时间；工具栏可添加、删除、按光标重新规划；检查器同步显示缩放块列表
- **检查器**：自动缩放与光标叠加参数，应用后调用 Rust 重新规划并重建 `.fcproj`
- **导出**：MP4 / MOV（H.264）、GIF（ffmpeg）、OTIO（ImageSequenceReference + 缩放 Marker）、FilmCraft `.fcproj`；视频可选择烘焙缩放与光标
- **语言**：`src/i18n/en.ts`、`src/i18n/zh.ts` 为独立语言文件，设置页可切换；新增语言只需新增文件并注册
- **主题**：深色 / 浅色 / 跟随系统；大面积背景使用中性灰阶，不引入色相，颜色只用于强调与操作

Recordly 仅作为交互参考；所有 UI 代码为本项目重写，未复制其源码或样式资源。

## 5. 数据流

1. 用户在录制台选择源，`start_recording` 启动捕获线程与光标线程
2. 捕获线程逐帧写入 JPEG；光标线程写入归一化轨迹；两者都使用同一个 `Instant` 起点
3. `stop_recording` 结束线程，写 `meta.json`
4. 适配层读取元数据，生成 FilmCraft `Project`，写出 `.fcproj` 与 `curiorec.json`
5. 前端打开编辑器：预览帧走 asset protocol；缩放与光标由 `ZoomSegment` / `CursorSample` 在前端实时求值
6. 修改效果参数 → `update_recording_effects` → 重写 `meta.json`、`.fcproj`、`curiorec.json`
7. 裁剪或手动编辑缩放块 → 对应命令写回 `meta.json` 并重建 `.fcproj`
8. 导出：ffmpeg 直接编码裁剪后的帧；勾选“烘焙缩放与光标”时先用 Rust 渲染临时帧（裁剪 + 缩放 + 光标），再编码
9. 可选：用原版 FilmCraft 打开 `.fcproj`，继续剪辑、调色、导出

## 6. 运行与验证

```bash
npm install
npm run dev:release      # 推荐：release 桌面应用，录制帧率正常（首次编译较久）
npm run tauri dev        # debug 桌面应用，便于改代码；录制很慢，仅用于调试 UI
npm run build            # 前端类型检查 + 生产构建
cargo test -p curiorec-effects
cargo test -p curiorec-adapter
cargo check -p curiorec  # Tauri 后端
```

仅看界面时可在浏览器执行 `npm run dev`：`src/lib/api.ts` 会提供演示数据，录制按钮模拟状态，便于 UI 评审。

## 7. 许可证边界（重要约束）

- FilmCraft：MIT / Apache-2.0
- 原版 Recordly：AGPL-3.0

禁止直接复制 Recordly 源码并入本项目二进制。交互思路可以参考，UI、捕获、效果代码全部从零重写，新代码采用 MIT / Apache-2.0。

## 8. 风险清单 & 避坑要点

1. **时钟同步**：帧时间戳与光标时间戳必须来自同一个录制起点；当前实现已统一使用 `Instant`
2. **DPI/多显示器坐标**：光标归一化基于捕获矩形；窗口移动、缩放或跨 DPI 时会有偏移，后续需要接入窗口位置变化事件
3. **上游 breaking change**：只允许 `curiorec-adapter` 依赖 `filmcraft-project` / `filmcraft-format` 等上游类型；其余层保持独立
4. **图像序列体积**：JPEG 逐帧存储简单可靠但占用大；后续可切换为分段视频或硬件编码
5. **工程兼容**：新增字段只写入 `meta.json` / Project 元数据，不改 schema；Motion 关键帧是上游既有能力
6. **平台差异**：光标采样目前仅 Windows；其他平台需补 ScreenCaptureKit / PipeWire 与指针接口

## 9. 路线与当前状态

| 阶段 | 内容 | 状态 |
|---|---|---|
| 1 | 目录隔离、workspace、上游可同步 | 已完成 |
| 2 | ScreenCaptureSource：屏幕/窗口枚举、帧流捕获、光标轨迹 | 已完成（Windows 光标与 DXGI 帧流；音频待补） |
| 3 | AutoZoomPan / CursorOverlay 求值 + Motion 关键帧导出 | 已完成 |
| 4 | Tauri + React 录制台、素材库、编辑器闭环 | 已完成 |
| 5 | 完整剪辑面板、导出编码 | 复用上游 `filmcraft-codec` / `filmcraft-export`，待接入 |
| 6 | 光标叠加成为上游一等效果 | 长期可选，需要上游扩展或小型补丁 |

## 10. 和外部联动能力

- 工程文件是标准 FilmCraft `.fcproj`，可被上游程序、脚本、MCP、control socket 使用
- `curiorec.json` 是轻量 sidecar，便于外部工具读取缩放窗口与光标配置
- 后续可把 `curiorec-capture` 的 ScreenCaptureSource 整理为上游 PR
