# 录制与屏幕采集方案参考

> 本文整理两个问题的结论：
> 1. 为什么基于 Tauri 的方案在录制时必须弹出“选择共享内容”的窗口，而 Recordly 不需要；
> 2. 当前代码使用的 xcap 与 DXGI 是什么关系，以及 OBS 在 Windows / macOS 下录制的差异。
>
> 对应代码状态：HEAD 为 `748af8e`（录制改用 xcap + Rust 原生管道），历史提交 `795e1c5` 为 WebView2 `getDisplayMedia` 方案的权限修改。
>
> **2026-12 更新**：录制已按平台分后端 —— Windows 使用 Windows Graphics Capture（WGC），失败时降级到 DXGI/GDI；macOS 使用 ScreenCaptureKit；系统音频在 Windows 走 WASAPI loopback、在 macOS 走 ScreenCaptureKit 音频流。本文保留最初的分析作为决策背景，实际实现以 `crates/curiorec-capture/src/platform/` 为准。

---

## 0. 当前实现（2026-12）

- 视频：
  - Windows：`platform/windows/wgc.rs`。`GraphicsCaptureItem`（显示器或窗口）→ `Direct3D11CaptureFramePool` → staging texture → RGBA。采集时排除系统光标，光标由 CurioRec 按轨迹绘制。
  - Windows 兜底：`platform/xcap_capture.rs`。WGC 在远程桌面/虚拟显示/部分系统上会返回 `E_NOINTERFACE`/`E_ACCESSDENIED`，此时显示器走 DXGI Desktop Duplication、窗口走 GDI，仍能录制。
  - macOS：`platform/macos/sck_shim.m` + `sck.rs`，`SCStream` 输出 `SCStreamOutputTypeScreen` 样本，转换为 RGBA。
  - 其他平台：`xcap_capture.rs`。
- 系统音频：
  - Windows：`platform/windows/wasapi.rs`，默认播放设备的 `AUDCLNT_STREAMFLAGS_LOOPBACK` 共享流，转 16-bit PCM，空闲补静音。
  - macOS：`platform/macos/audio.rs`，第二条 `SCStream` 打开 `capturesAudio`（macOS 13+）。
- 编码：帧流经 `native_video.rs` 交给 ffmpeg（libx264 / NVENC / AMF / QSV），恒定帧率由上一帧补齐。
- 旧的 WebView `getDisplayMedia` 路径仍保留为 `web.rs`，但桌面端已不再依赖它。

---

## 1. 当前实现状态

- 原生录制入口：`src-tauri/src/commands.rs` → `start_native_recording`
- 采集与编码：`crates/curiorec-capture/src/native_video.rs`
  - `Monitor::video_recorder_with_options()` → `VideoRecorder::start()`
  - 帧经 channel 取出 → CPU 缩放 → 写入 ffmpeg stdin
  - 输出 H.264/MP4（或 VP9/WebM），不落地 JPEG 序列
- 依赖：`xcap = "0.9.11"`，未启用 `wgc` feature
- 因此 Windows 下实际链路为：
  - **视频**：DXGI Desktop Duplication（`IDXGIOutputDuplication`）
  - **首帧截图 seed**：GDI BitBlt
  - **窗口截图**：GDI / PrintWindow
- 旧 WebView 链路仍保留为兜底：
  - 前端：`src/lib/webCapture.ts`
  - 后端：`crates/curiorec-capture/src/web.rs`
  - Chromium 开关：`src-tauri/src/lib.rs` 中的 `screen_capture_browser_args()`

---

## 2. 为什么 Tauri 方案必须弹出浏览器选屏框

### 2.1 795e1c5 的链路

```
前端 getDisplayMedia()
  → WebView2（Edge / Chromium）
  → Chromium 自己的“选择要共享的内容”选择器
```

Chromium 出于规范与安全设计，`getDisplayMedia()` 默认**必须让用户选源**。WebView2 也没有提供“由宿主程序指定某个采集源”的 API（与 Electron 不同）。因此 795e1c5 只能使用 Chromium 私有命令行开关硬编码默认选中：

- `--auto-select-desktop-capture-source="屏幕"`：按源名称子串匹配，取第一个匹配项
- `--use-fake-ui-for-media-stream`：跳过授权 UI

这不是真正的“程序化选源”，而是绕过手段，因此存在以下问题：

| 问题 | 说明 |
|---|---|
| 无法精确选屏 | 只能按名称子串命中“第一个匹配项”，多显示器无法区分 |
| 名称本地化 | 中文 Windows 用“屏幕”，英文用 `Entire screen`，系统语言/版本变化即失效 |
| 非公开契约 | Chromium 内部开关，Edge 更新后可能失效 |
| 匹配失败仍弹窗 | 源名称对不上时依然会弹出选择器 |
| 权限副作用 | `--use-fake-ui-for-media-stream` 会连带自动放行麦克风/摄像头授权 |
| 仍受规范约束 | 需要用户手势与 DisplayCapture 权限响应 |

### 2.2 Recordly 为什么不需要

Recordly 是 **Electron** 应用，且采集不在浏览器层：

1. **主进程特权 API**
   - `desktopCapturer.getSources()` 枚举源
   - `session.setDisplayMediaRequestHandler()` 在渲染进程调用 `getDisplayMedia()` 时直接回调指定 source，**完全不弹选择器**
   - 例外：Linux/Wayland 仍会走系统 picker；macOS 可选用 `useSystemPicker`

2. **原生采集后端**
   - Windows：自带的 C++ **Windows.Graphics.Capture（WGC）** helper + WASAPI 系统音频
   - macOS：**ScreenCaptureKit**
   - Linux：才回退到 Electron 采集 API

也就是说，差别不是“Tauri 不行、Electron 行”，而是**采集发生在哪一层**：

- Recordly 把采集搬到原生层 → 没有浏览器选源概念
- 旧 CurioRec 把采集放在 WebView 层 → 必须遵守 Chromium 的选源规则

### 2.3 Tauri 下的可选方案

| 方案 | 免弹窗 | 精确选屏 | 说明 |
|---|---|---|---|
| A. WebView + Chromium 开关（795e1c5） | 多数情况可以 | 否 | 只能模糊命中，脆弱、无法区分多显示器，且会顺带放行媒体权限 |
| B. WebView2 `ScreenCaptureStarting` 拦截 | 部分 | 否 | WebView2 新版本提供该事件（`ICoreWebView2_27` / `CoreWebView2Frame6`），但只能 Cancel / Handled / Defer，**不能注入指定 source**；Tauri 也未暴露，需要 unsafe COM |
| C. 原生采集（Recordly 路线） | 是 | 是 | Windows 用 WGC 或 DXGI，macOS 用 ScreenCaptureKit，ffmpeg 编码。无弹窗、按显示器 ID 精确选屏、可排除系统光标 |
| D. 混合：UI 选源 + 原生采集为主，Web 路径兜底 | 是 | 是 | 工程上最稳的路径 |

核心结论：**WebView2 没有 Electron `setDisplayMediaRequestHandler` 的等价能力**，因此“在 WebView 里免弹窗且精确选屏”这条路不成立，只能在“Chromium 开关的模糊自动选”与“自己原生采集”之间二选一。

---

## 3. xcap 与 DXGI 的关系与差异

xcap 是跨平台封装库，**Windows 后端本身就是 DXGI**。所以两者不是并列关系，而是“封装层 vs 底层 API”。

| 维度 | 直接用 DXGI | 通过 xcap（当前实现） |
|---|---|---|
| 本质 | Windows 8+ 桌面复制 API | 跨平台封装，Windows 下内部即 DXGI |
| 采集对象 | 只能整块显示器（per-output duplication） | 统一 API 表达 monitor / window / region |
| 输出格式 | D3D11 纹理（通常 BGRA） | 转成 `RgbaImage` / `Frame`，需 CPU 逐像素转换 |
| 性能 | GPU 纹理，理论上可零拷贝直送编码器 | 多一次 GPU→CPU 回读 + BGRA→RGBA，4K 下是主要开销 |
| 帧率控制 | 自己 `AcquireNextFrame` + 时间戳节流 | xcap 内部按 fps 节流 |
| 静态画面 | 无更新时拿不到新帧（超时） | 同样如此，因此当前代码用一张静态截图作为首帧 seed |
| 光标 | 默认不含光标，可自行绘制或忽略 | `captures_cursor` 参数仅 macOS 生效，Windows 实际不控光标 |
| 窗口采集 | 不支持 | 窗口走 GDI/PrintWindow（旧 API），无法录硬件加速窗口 |
| 失败场景 | 独占全屏、GPU 切换、受保护内容、混合显卡易触发 `AcquireNextFrame` 超时，需要重建 duplication | xcap 对这类恢复处理不完整，可能直接报错 |
| 跨平台 | 仅 Windows | macOS 用 ScreenCaptureKit，Linux 用 X11 / Wayland portal |
| 编码 | 不负责 | 不负责（项目自己管道给 ffmpeg） |

补充：xcap 提供 `wgc` feature，开启后 Windows 采集切换到 **Windows.Graphics.Capture（WGC）**，截图和视频都走 WGC，可录窗口、更干净地排除光标、语义更现代；当前仓库未开启，所以是 DXGI + GDI。

当前实现的取舍是：**牺牲一部分性能与控制力，换取跨平台统一接口**。若要进一步抠性能/画质（窗口录制、系统音频、HDR、精确光标、零拷贝），需要绕开 xcap 直接使用 DXGI/WGC。

### 3.1 xcap 已知性能注意点

- 逐像素 BGRA→RGBA 转换在 dev（未优化）模式下非常慢，会导致录制帧率不足、播放卡顿；已在 `Cargo.toml` 中为 xcap 单独开启 `opt-level=3`。
- DXGI 在画面静止时不产生新帧，录制端需要“静态帧补齐”或 seed 帧策略，否则会出现时间轴空洞。

---

## 4. OBS 在 Windows 与 macOS 下的录制差异

差异本质是两个系统的采集、音频、权限体系不同，OBS 只是分别适配。

| 维度 | Windows | macOS |
|---|---|---|
| 屏幕采集 API | DXGI Desktop Duplication / WGC / BitBlt 三套可选，Automatic 自动选择 | OBS 30+ 使用 ScreenCaptureKit（旧版本为 CGDisplayStream） |
| 窗口采集 | WGC、BitBlt，或 Game Capture 注入 hook | 只能 ScreenCaptureKit / CGWindowList，**没有 Game Capture** |
| 游戏采集 | 有专用 Game Capture，性能最好，但可能被反作弊拦截 | 无专用方案，只能当普通窗口/屏幕录制 |
| 系统音频 | WASAPI loopback，原生支持“桌面音频”和“应用音频捕获”（Win10 2004+） | 老系统必须安装 BlackHole / Loopback 等虚拟声卡；OBS 30 + macOS 13+ 才有原生 macOS Audio Capture 源 |
| 麦克风 | WASAPI 输入 | CoreAudio |
| 权限 | 基本无系统级录屏权限概念 | 必须授予“屏幕录制”权限，授权后通常需重启 OBS；macOS 15 起还会周期性重新确认 |
| 硬件编码 | NVENC / AMF / QuickSync / Media Foundation / x264 | 只有 VideoToolbox（H.264/HEVC）和 x264；Apple Silicon 走统一内存硬件编码 |
| HDR | WGC/DXGI 支持 HDR 采集与色调映射，HDR 输出较完善 | EDR/HDR 支持较弱，OBS 侧能力有限 |
| 多显示器/缩放 | 每显示器 DPI，混合 DPI 有坑；混合显卡存在跨 GPU 复制问题 | Retina 按物理像素（2x）采集，需要自行处理画布缩放；统一内存无拷贝开销 |
| 光标 | 采集时可包含/排除，可加点击效果 | ScreenCaptureKit 可控光标，但可调项少于 Windows |
| 受保护内容 | DRM 视频通常黑屏 | 同样黑屏 |
| 典型问题 | 独占全屏、HDR 开关、混合显卡、Game Capture 被反作弊拦截 | 权限未授予/未重启、系统音频需虚拟声卡、macOS 大版本升级后采集源回归 bug |

一句话总结：

- **Windows**：API 多、能力强，坑集中在多 GPU 与采集方式选择；
- **macOS**：采集统一到 ScreenCaptureKit，但权限与系统音频是两道坎，游戏采集基本没有。

---

## 5. 对 CurioRec 的结论

1. 旧 xcap 的 DXGI 路径与 OBS 的 “DXGI Desktop Duplication” 是同一底层。OBS 能在此之上实现 HDR、光标控制、零拷贝，是因为它直接持有 D3D11 纹理并接入自己的渲染/编码管线；xcap 强制回读为 `RgbaImage`，这一步是旧实现帧率与 CPU 的主要成本。
2. 现已按平台分后端：
   - Windows：WGC（显示器和窗口），并用 DXGI/GDI 兜底；光标排除后自绘
   - macOS：ScreenCaptureKit（视频 + 音频）
3. 音频参考 OBS：
   - Windows：WASAPI loopback（默认播放设备）
   - macOS：ScreenCaptureKit 的 `capturesAudio`，不再要求虚拟声卡
4. 旧 WebView `getDisplayMedia` 路径仅作为降级兜底，不再依赖 `--auto-select-desktop-capture-source`；保留它就要接受可能弹窗或选错屏。
5. 已知限制：WGC 在远程桌面/部分虚拟显示驱动下不可用；macOS 13+ 才有系统音频，且需要在“系统设置 ▸ 隐私与安全性 ▸ 屏幕录制”授权后重启应用。

---

## 6. 参考资料

- [xcap 仓库](https://github.com/nashaofu/xcap)
- [xcap dxgi_video_recorder.rs](https://github.com/nashaofu/xcap/blob/master/src/windows/dxgi_video_recorder.rs)
- [xcap Cargo.toml（wgc feature）](https://github.com/nashaofu/xcap/blob/master/Cargo.toml)
- [Microsoft DXGI Desktop Duplication API](https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/desktop-dup-api)
- [WebView2 ICoreWebView2_27 / ScreenCaptureStarting](https://learn.microsoft.com/en-us/microsoft-edge/webview2/reference/win32/icorewebview2_27)
- [CoreWebView2ScreenCaptureStartingEventArgs](https://learn.microsoft.com/en-us/dotnet/api/microsoft.web.webview2.core.corewebview2screencapturestartingeventargs)
- [Electron session.setDisplayMediaRequestHandler](https://www.electronjs.org/docs/latest/api/session)
- [Electron desktopCapturer](https://www.electronjs.org/docs/latest/api/desktop-capturer)
- [Recordly](https://github.com/webadderallorg/Recordly)
- [OBS macOS Desktop Audio Capture Guide](https://obsproject.com/kb/macos-desktop-audio-capture-guide)
- [OBS Window & Monitor Capture（DeepWiki）](https://deepwiki.org/obsproject/obs-studio/3.2.2-window-and-monitor-capture)
