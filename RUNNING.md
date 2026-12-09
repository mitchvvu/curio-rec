# Curio Rec 运行说明

在项目根目录 `d:\_Code\curio-rec` 执行：

## 1. 首次准备

```powershell
npm install
```

需要：

- Node.js 18+
- Rust stable（MSVC 工具链）
- Windows WebView2（Win10/11 通常已自带）
- 导出视频需要 `ffmpeg` 在 PATH 中，可用 `ffmpeg -version` 检查
- Windows 录制走 Windows Graphics Capture；在远程桌面或虚拟显示驱动下会自动降级到 DXGI/GDI
- macOS 需要 macOS 13+，并在“系统设置 ▸ 隐私与安全性 ▸ 屏幕录制”授权后重启应用，系统音频才可用
- 在非 macOS 主机上可以只做 macOS 后端的类型检查：`cargo check -p curiorec-capture --features macos-check`

## 2. 启动桌面程序（推荐）

```powershell
npm run tauri dev
```

首次启动会编译 Rust，耗时较长；之后会快很多。

如果需要更流畅的真实录制/导出性能，用 release 模式：

```powershell
npm run dev:release
```

## 2.1 录制与导出冒烟测试

不启动界面，直接验证平台采集 + 系统音频 + 编码：

```powershell
cargo run --example record_native -p curiorec-capture
```

输出在 `target\curiorec-native-example\<id>\`，包含 `screen.mp4`、`system_audio.wav`、`meta.json`。

把一次录制导出为 Final Cut Pro 7 XML（Premiere Pro 可直接导入）：

```powershell
cargo run --example export_xml -p curiorec-adapter -- target\curiorec-native-example\<id>
```

## 3. 只预览 UI（浏览器）

```powershell
npm run dev
```

然后打开 `http://localhost:1420`。这个模式使用 demo 数据，不会真正录制、保存或调用 ffmpeg。

## 4. 打包正式版本

```powershell
npm run tauri build
```

安装包输出在 `target\release\bundle\` 下。
