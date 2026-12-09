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

捕获按平台分后端，不再依赖 `xcap` 的统一帧循环：

- **Windows**：**Windows Graphics Capture（WGC）**，显示器和窗口都从各自的 `GraphicsCaptureItem` 取帧（D3D11 纹理 → staging → RGBA），窗口被遮挡或使用硬件加速时也能正确录制；采集时排除系统光标，光标由 CurioRec 自己按轨迹绘制。WGC 在某些会话（远程桌面、虚拟显示驱动、旧系统）会返回 `E_NOINTERFACE`/`E_ACCESSDENIED`，此时自动降级到 **DXGI Desktop Duplication（显示器）+ GDI（窗口）** 的 `xcap` 路径，保证仍能录制。
- **macOS**：**ScreenCaptureKit**（`SCStream`），显示器和窗口统一走 SCK；Objective-C 桥接层在 `src/platform/macos/sck_shim.m`，由 `build.rs` 编译。
- **其他平台**：`xcap` 兜底；系统音频暂未实现，开启时会明确报错而不是产出空轨。
- `sources`：仍用 `xcap` 枚举显示器和可见窗口（不参与录制热路径），显示器带缩略图；`resolve_source` 把 `monitor:<id>` / `window:<id>` 解析为可捕获句柄
- `recorder`：旧的 JPEG 帧序列录制器保留用于兼容旧工程；新的 `NativeSession` 走平台帧流 + ffmpeg，直接写 H.264/MP4
- **恒定帧率**：采集管道跟不上时用上一帧复制填充缺失槽位，保证工程时长与真实时长一致
- `cursor`：Windows 下通过 `GetCursorPos` + `GetAsyncKeyState` 采样指针位置与按键，归一化到捕获区域（0..1）
- **系统音频**：Windows 用 **WASAPI loopback**（默认播放设备的共享模式回环流，48 kHz / 16-bit / 立体声，空闲时按墙钟补静音）；macOS 用 **ScreenCaptureKit 的音频流**（`capturesAudio`，macOS 13+）。麦克风与系统音频分别落成 `microphone.wav` 与 `system_audio.wav`，工程里是两条独立音轨，导出时按各自偏移混合
- **时钟**：设备/音频流启动慢，所以侧轨先开、屏幕最后开；`video_offset_ms` 记录首帧相对会话起点的时间。侧轨的 `offset_ms` 同样相对会话起点，工程和导出会把侧轨早于首帧的部分裁掉，保证三条轨对齐
- `meta.json`：录制结束后落盘，包含帧索引、光标轨迹、自动缩放与光标叠加配置、系统音频、工程路径
- 目录结构：`<app_data>/recordings/<id>/{meta.json, preview.jpg, screen.mp4, microphone.wav, system_audio.wav, curiorec.json, CurioRec-<id>.fcproj}`

性能提示：JPEG 缩放/编码依赖优化编译。`npm run tauri dev` 的 debug 构建录制速度很慢，真实录制请用 `npm run dev:release`；正式打包默认就是 release。

冒烟测试（会真实录 3 秒，输出到 `target/curiorec-native-example`）：

```bash
cargo run --example record_native -p curiorec-capture
```

### 3.2 curiorec-effects（录屏原生效果）

**AutoZoomPan**

- 输入：归一化光标轨迹（坐标 + 按键 + 时间）
- **缩放时机**（参考 Recordly 已公开的交互思路，未读取或复制其 AGPL 源码）：
  - 以“交互活动”而不是“光标位移”为单位：点击簇权重最高；持续 700 ms 以上、包围盒不超过画面 55% 的局部操作（拖拽、点按、局部移动）也会形成一个较弱的锚点
  - 指针速度超过约 0.10 画面宽度/秒的连续片段视为活动段；活动段之间短于 `idle_split_ms` 的间隔会被合并
  - 相邻锚点时间近且中心相近时合并为一个窗口；窗口之间保留 250 ms 冷却，避免镜头反复推拉
  - 每个窗口有提前量（≥500 ms）、持续段和收尾（≥600 ms），并受 `min_hold_ms`、`max_segment_ms`、录制时长与下一个窗口约束，绝不重叠
  - 焦点按 `padding` 限制在画面内，点击权重（`click_weight`）主导合并后的焦点
- **动画曲线**：缩放倍数与画面位置都使用 **余弦缓入缓出**（`0.5 - 0.5·cos(πt)`，两端速度为 0），**不使用贝塞尔曲线**。光标跟随的平移同样用该曲线在固定时长（120–600 ms，由 `follow_smoothing` 决定）内滑到新目标，无过冲、无跳变
- 输出：`ZoomSegment { startMs, endMs, centerX, centerY, zoom }`
- 播放求值：`camera_at` / `camera_at_with_cursor` 与预览、时间线共用同一份数据；导出到 FilmCraft 时按 16 ms（缓动段）/ 100 ms（保持段）采样为 **Linear 关键帧**，把曲线烘焙进数值，避免引擎用 Bezier 重新解释

**CursorOverlay**

- 输入：同一份光标轨迹
- 输出：`CursorState { x, y, visible, clickStrength }`
- 支持平滑插值、空闲隐藏、点击脉冲；渲染由前端 Canvas/CSS 完成

### 3.3 curiorec-adapter（引擎桥接）

- 把一次录制构造成上游 `filmcraft_project::Project`：
  - 原生 MP4 录制：1 个 `MediaKind::Movie` 媒体项（`screen.mp4`），裁剪体现为片段的 `source_in`
  - 旧 JPEG 录制：1 个图像序列媒体项（`MediaKind::ImageSequence`，指向 `frames/frame_000000.jpg`）
  - 1 个序列 + 视频轨（背景 / 屏幕 / 摄像头）+ 音频轨（麦克风 / 系统音频）
  - 自动缩放转换为 **Motion 效果的 Scale / Position 关键帧**（**Linear** 插值，按曲线密集采样）
- 用上游 `filmcraft_format::encode` 写成标准 `.fcproj`；原版 FilmCraft 可直接打开、播放、继续调色与剪辑
- **Final Cut Pro 7 XML（xmeml）导出**：调用上游 `filmcraft-interchange` 的 `export(..., Format::Fcp7Xml, ...)`，由引擎生成 `xmeml version="5"` 文档（Premiere Pro 原生可导入），包含 Basic Motion（Scale / Center / Anchor）关键帧、Opacity、两条音频轨与绝对 `file://` 媒体路径。**engine 目录不做任何修改**，CurioRec 只作为调用方；交换层报告（如“关键帧按帧取整”）通过导出的 notes 展示
- 光标轨迹保存在同目录 `meta.json`；录屏配置同时写入 `curiorec.json` 与媒体项的 Project 元数据，供 CurioRec 编辑器回读

> 说明：上游 FilmCraft 的 Effect 注册表是编译期静态数据，没有 `register_effect` 公开接口。当前用 Motion 关键帧承载缩放，是零侵入且立即可互通的方案；光标叠加属于 CurioRec 自己的预览/合成层。后续若要把光标变成上游一等效果，需要向上游提交扩展或维护一个小的引擎补丁（属于阶段 6）。

## 4. UI 层：Tauri + React

### src-tauri

- Tauri 2，无边框窗口 + 自定义标题栏
- 状态：`AppState { native_recorder: Mutex<Option<NativeSession>>, recordings_dir, export }`（旧的 `Recorder` / `WebRecorder` 保留）
- 命令：
  - `list_capture_sources` / `start_native_recording` / `recording_status` / `stop_native_recording` / `abort_native_recording`
  - `list_cameras` / `list_microphones`
  - `list_recordings` / `get_recording` / `delete_recording`
  - `update_recording_effects`（保存效果配置并重建工程）
  - `update_recording_trim`（裁剪入点/出点，重建工程）
  - `update_recording_zoom_segments`（手动增删改缩放块，重建工程）
  - `start_export` / `export_status`（MP4 / MOV / GIF / OTIO / **FCP7 XML** / fcproj，带进度与 notes）
  - `app_info` / `reveal_in_folder`
- 通过 asset protocol 安全暴露录制目录，预览直接用本地文件，不把整段视频塞进 IPC

### src（React）

- **录制台**：屏幕/窗口切换（窗口现在可直接录制）、缩略图选择、帧率、光标轨道、自动缩放强度、光标叠加、**系统音频开关**、摄像头与麦克风选择、实时 HUD 与帧计数
- **素材库**：封面、时长、分辨率、打开编辑器、定位文件夹、删除
- **编辑器**：播放/暂停（空格）、时间线拖动、缩放窗口可视化、光标点击点、实时预览（CSS transform 复现缩放、光标叠加）
- **简单裁剪**：画面片段两端有橙色把手，拖动即设入点/出点；检查器提供“在播放头设入点/出点/重置裁剪”
- **缩放块编辑**：时间线上拖动块主体移动、拖左右边缘改起止时间；工具栏可添加、删除、按光标重新规划；检查器同步显示缩放块列表
- **检查器**：自动缩放与光标叠加参数，应用后调用 Rust 重新规划并重建 `.fcproj`
- **导出**：MP4 / MOV（H.264）、GIF（ffmpeg）、OTIO、**Final Cut Pro 7 XML（xmeml）**、FilmCraft `.fcproj`；视频可选择烘焙缩放与光标，多音轨按麦克风 + 系统音频自动混音
- **语言**：`src/i18n/en.ts`、`src/i18n/zh.ts` 为独立语言文件，设置页可切换；新增语言只需新增文件并注册
- **主题**：深色 / 浅色 / 跟随系统；大面积背景使用中性灰阶，不引入色相，颜色只用于强调与操作

Recordly 仅作为交互参考；所有 UI 代码为本项目重写，未读取或复制其 AGPL 源码或样式资源。

## 5. 数据流

1. 用户在录制台选择源，`start_native_recording` 启动平台捕获线程、光标线程，并按需启动麦克风 / 系统音频采集
2. 平台帧流按 fps 送帧，编码线程用上一帧补齐缺失槽位后写入 ffmpeg；光标线程写入归一化轨迹；音频线程写 WAV
3. `stop_native_recording` 结束线程，ffmpeg 收尾，写 `meta.json` 并生成封面
4. 适配层读取元数据，生成 FilmCraft `Project`，写出 `.fcproj` 与 `curiorec.json`
5. 前端打开编辑器：预览视频走 asset protocol；缩放与光标由 `ZoomSegment` / `CursorSample` 在前端实时求值
6. 修改效果参数 → `update_recording_effects` → 重写 `meta.json`、`.fcproj`、`curiorec.json`
7. 裁剪或手动编辑缩放块 → 对应命令写回 `meta.json` 并重建 `.fcproj`
8. 导出：视频走 ffmpeg（必要时先渲染裁剪 + 缩放 + 光标帧）；XML 走 `curiorec_adapter::export_fcp7` → 上游 `filmcraft-interchange`
9. 可选：用原版 FilmCraft 打开 `.fcproj`，或用 Premiere Pro 导入 `.xml`，继续剪辑、调色、导出

## 6. 运行与验证

```bash
npm install
npm run dev:release      # 推荐：release 桌面应用，录制帧率正常（首次编译较久）
npm run tauri dev        # debug 桌面应用，便于改代码；录制很慢，仅用于调试 UI
npm run build            # 前端类型检查 + 生产构建
cargo test -p curiorec-effects
cargo test -p curiorec-adapter
cargo test -p curiorec-capture
cargo check -p curiorec  # Tauri 后端

# 真实录制冒烟测试（WGC/SCK + 系统音频 + MP4 编码）
cargo run --example record_native -p curiorec-capture
# 把一次录制导出为 FCP7 XML 和 .fcproj
cargo run --example export_xml -p curiorec-adapter -- <recording dir>
```

仅看界面时可在浏览器执行 `npm run dev`：`src/lib/api.ts` 会提供演示数据，录制按钮模拟状态，便于 UI 评审。

## 7. 许可证边界（重要约束）

- FilmCraft：MIT / Apache-2.0
- 原版 Recordly：AGPL-3.0

禁止直接复制 Recordly 源码并入本项目二进制，也不读取其 AGPL 源码。缩放“时机”的实现依据其公开描述独立重写（点击/局部交互驱动、提前量、冷却、缓入缓出），UI、捕获、效果代码全部从零重写，新代码采用 MIT / Apache-2.0。

## 8. 风险清单 & 避坑要点

1. **时钟同步**：侧轨（麦克风/系统音频）先启动，屏幕最后启动；`video_offset_ms` 记录首帧相对会话起点的时间，侧轨的 `offset_ms` 同样相对会话起点。工程与导出按两者差值裁掉预滚或补延迟；WASAPI 空闲时按墙钟补静音
2. **DPI/多显示器坐标**：光标归一化基于捕获矩形；窗口移动、缩放或跨 DPI 时会有偏移，后续需要接入窗口位置变化事件
3. **上游 breaking change**：只允许 `curiorec-adapter` 依赖 `filmcraft-project` / `filmcraft-format` / `filmcraft-interchange` 等上游类型；其余层保持独立
4. **WGC 会话限制**：远程桌面、部分虚拟显示驱动会让 WGC 返回拒绝访问；已用 DXGI/GDI 兜底，但兜底路径的性能与窗口覆盖能力不如 WGC
5. **工程兼容**：新增字段只写入 `meta.json` / Project 元数据，不改 schema；Motion 关键帧是上游既有能力
6. **macOS 验证**：SCK 桥接层需要 macOS 13+ 与“屏幕录制”权限；本仓库在 Windows 上开发，macOS 路径已能通过 `cargo check -p curiorec-capture --features macos-check` 做类型检查，但 Objective-C 桥接仍需在真机编译验证。macOS 的光标轨迹采样尚未实现（当前仅 Windows），因此 macOS 的自动缩放与光标叠加暂时没有输入
7. **FCP7 XML 限制**：仅支持电影录制（`.mp4`）；JPEG 帧序列请先导出 MP4。音频轨与 Motion 关键帧会被写出，其他 FilmCraft 效果以引擎报告为准

## 9. 路线与当前状态

| 阶段 | 内容 | 状态 |
|---|---|---|
| 1 | 目录隔离、workspace、上游可同步 | 已完成 |
| 2 | 平台捕获：Windows WGC + DXGI 兜底、macOS ScreenCaptureKit、窗口录制、光标轨迹、系统音频 | 已完成（Windows WGC 在普通会话可用并对远程/虚拟显示降级；macOS 需真机验证） |
| 3 | AutoZoomPan / CursorOverlay 求值 + Motion 关键帧导出 | 已完成（交互活动驱动 + 余弦缓入缓出 + Linear 采样） |
| 4 | Tauri + React 录制台、素材库、编辑器闭环 | 已完成 |
| 5 | 完整剪辑面板、导出编码 | 复用上游 `filmcraft-codec` / `filmcraft-export`，部分接入 |
| 6 | FCP7 XML / Premiere 互通 | 已完成（调用上游 `filmcraft-interchange`，engine 未修改） |
| 7 | 光标叠加成为上游一等效果 | 长期可选，需要上游扩展或小型补丁 |

## 10. 和外部联动能力

- 工程文件是标准 FilmCraft `.fcproj`，可被上游程序、脚本、MCP、control socket 使用
- 导出的 `.xml` 是标准 xmeml v5，可直接被 Premiere Pro / Final Cut Pro 7 导入
- `curiorec.json` 是轻量 sidecar，便于外部工具读取缩放窗口、光标与音频配置
- 后续可把 `curiorec-capture` 的 WGC/SCK 后端整理为上游 PR
