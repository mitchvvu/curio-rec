//! Windows Graphics Capture (WGC): monitors and windows as RGBA frames.
//!
//! WGC is the same API family OBS uses for its Windows 10/11 display and window capture: a
//! `GraphicsCaptureItem` (monitor or window) feeds a D3D11 frame pool, and each frame is a GPU
//! texture. We copy the texture into a staging texture, map it, and hand tightly packed RGBA rows to
//! the encoder.
//!
//! The system pointer is excluded from the capture (`SetIsCursorCaptureEnabled(false)`): CurioRec
//! records the cursor as a separate track and draws its own overlay, which is what makes the
//! cursor style, smoothing, click effects and idle hiding possible.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::time::{Duration, Instant};

use core::ffi::c_void;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{HMODULE, HWND, POINT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, D3D11CreateDevice,
    ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{HMONITOR, MONITOR_DEFAULTTONEAREST, MonitorFromPoint};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::RoGetActivationFactory;
use windows::core::{GUID, HRESULT, HSTRING, Interface, imp::define_interface};

use crate::Result;
use crate::platform::{Frame, Message, interval, report_error, send_frame};
use crate::sources::{CaptureSource, SourceKind};

// `IGraphicsCaptureItemInterop` is a WinRT activation factory interface that windows-rs does not
// generate (it lives in the SDK's `windows.graphics.capture.interop.h`, not in the winmd). Its IID is
// fixed by the SDK.
define_interface!(
    IGraphicsCaptureItemInterop,
    IGraphicsCaptureItemInterop_Vtbl,
    0x3628e81b_3c5a_4c60_b7f4_23ce0e0c2b03
);

#[repr(C)]
#[allow(non_snake_case, reason = "COM vtable slot names are fixed by the SDK")]
pub struct IGraphicsCaptureItemInterop_Vtbl {
    pub base__: windows::core::IUnknown_Vtbl,
    pub CreateForWindow:
        unsafe extern "system" fn(*mut c_void, HWND, *const GUID, *mut *mut c_void) -> HRESULT,
    pub CreateForMonitor:
        unsafe extern "system" fn(*mut c_void, HMONITOR, *const GUID, *mut *mut c_void) -> HRESULT,
}

impl IGraphicsCaptureItemInterop {
    unsafe fn create_for_window(&self, window: HWND) -> windows::core::Result<GraphicsCaptureItem> {
        let mut item: Option<GraphicsCaptureItem> = None;
        unsafe {
            (Interface::vtable(self).CreateForWindow)(
                Interface::as_raw(self),
                window,
                &GraphicsCaptureItem::IID,
                &mut item as *mut _ as *mut *mut c_void,
            )
        }
        .ok()?;
        item.ok_or_else(|| windows::core::Error::from(HRESULT(0x8000_4005u32 as i32)))
    }

    unsafe fn create_for_monitor(
        &self,
        monitor: HMONITOR,
    ) -> windows::core::Result<GraphicsCaptureItem> {
        let mut item: Option<GraphicsCaptureItem> = None;
        unsafe {
            (Interface::vtable(self).CreateForMonitor)(
                Interface::as_raw(self),
                monitor,
                &GraphicsCaptureItem::IID,
                &mut item as *mut _ as *mut *mut c_void,
            )
        }
        .ok()?;
        item.ok_or_else(|| windows::core::Error::from(HRESULT(0x8000_4005u32 as i32)))
    }
}

/// The capture thread entry point. A failure is returned to the dispatcher, which falls back to
/// DXGI/GDI when WGC produced no frame at all.
pub(crate) fn run(
    source: &CaptureSource,
    fps: u32,
    sender: SyncSender<Message>,
    stop: Arc<AtomicBool>,
    delivered: Arc<AtomicBool>,
) -> Result<()> {
    let com = ComGuard::new();
    let result = capture(source, fps, &sender, &stop, &delivered);
    drop(com);
    result
}

struct ComGuard(bool);

impl ComGuard {
    fn new() -> Self {
        // S_OK / S_FALSE initialize this thread; RPC_E_CHANGED_MODE means someone already picked a
        // different apartment model, which WGC still works with.
        let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        Self(initialized)
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

fn capture(
    source: &CaptureSource,
    fps: u32,
    sender: &SyncSender<Message>,
    stop: &Arc<AtomicBool>,
    delivered: &Arc<AtomicBool>,
) -> Result<()> {
    let item = capture_item(source)?;
    let size = item
        .Size()
        .map_err(|error| crate::CaptureError::Backend(format!("WGC item size: {error}")))?;
    if size.Width <= 0 || size.Height <= 0 {
        return Err(crate::CaptureError::Backend(
            "the window has no drawable surface (it may be minimized)".into(),
        ));
    }

    let mut device: Option<ID3D11Device> = None;
    let mut context: Option<ID3D11DeviceContext> = None;
    let levels = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1];
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&levels),
            windows::Win32::Graphics::Direct3D11::D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .map_err(|error| {
            crate::CaptureError::Backend(format!("cannot create the D3D11 device: {error}"))
        })?;
    }
    let device = device.ok_or_else(|| {
        crate::CaptureError::Backend("D3D11 returned no device for screen capture".into())
    })?;
    let context = match context {
        Some(context) => context,
        None => unsafe { device.GetImmediateContext() }.map_err(|error| {
            crate::CaptureError::Backend(format!("cannot get the D3D11 context: {error}"))
        })?,
    };

    let winrt_device = direct3d_device(&device)?;
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &winrt_device,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        3,
        size,
    )
    .map_err(|error| {
        crate::CaptureError::Backend(format!("cannot create the WGC frame pool: {error}"))
    })?;
    let session = pool.CreateCaptureSession(&item).map_err(|error| {
        crate::CaptureError::Backend(format!("cannot create the WGC session: {error}"))
    })?;
    // The pointer is recorded separately; the border is a Windows 11 capture affordance that must
    // not end up in the video. Both calls are best-effort on older Windows builds.
    if session.SetIsCursorCaptureEnabled(false).is_err() {
        log::warn!(
            "Windows Graphics Capture cannot exclude the system cursor on this build; \
             the recording will contain the system pointer as well as CurioRec's overlay"
        );
    }
    let _ = session.SetIsBorderRequired(false);
    session.StartCapture().map_err(|error| {
        crate::CaptureError::Backend(format!(
            "cannot start screen capture ({error}); check Windows Settings ▸ Privacy ▸ Screen capture"
        ))
    })?;

    let frame_interval = interval(fps);
    let mut next = Instant::now();
    let mut staging: Option<(ID3D11Texture2D, u32, u32)> = None;

    while !stop.load(Ordering::Relaxed) {
        let mut captured = false;
        if let Ok(frame) = pool.TryGetNextFrame() {
            let Ok(surface) = frame.Surface() else {
                continue;
            };
            let Ok(access) = surface.cast::<IDirect3DDxgiInterfaceAccess>() else {
                continue;
            };
            let Ok(texture) = (unsafe { access.GetInterface::<ID3D11Texture2D>() }) else {
                continue;
            };
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            unsafe { texture.GetDesc(&mut desc) };
            if let Some(bytes) = read_texture(&device, &context, &texture, &mut desc, &mut staging)
            {
                match Frame::new(desc.Width, desc.Height, bytes) {
                    Ok(frame) => {
                        send_frame(sender, frame);
                        delivered.store(true, Ordering::Relaxed);
                    }
                    Err(error) => report_error(sender, error.to_string()),
                }
                captured = true;
            }
        }

        let now = Instant::now();
        if captured {
            next = now + frame_interval;
            continue;
        }
        if now >= next {
            // WGC only produces frames when the screen changes. Poll slowly; the encoder duplicates
            // the last frame for gaps, and a slower poll keeps idle CPU use low.
            std::thread::sleep(Duration::from_millis(3));
            if now.duration_since(next) > Duration::from_secs(1) {
                next = now;
            }
        } else {
            std::thread::sleep((next - now).min(Duration::from_millis(3)));
        }
    }

    let _ = session.Close();
    let _ = pool.Close();
    Ok(())
}

fn capture_item(source: &CaptureSource) -> Result<GraphicsCaptureItem> {
    let factory: IGraphicsCaptureItemInterop = unsafe {
        RoGetActivationFactory(&HSTRING::from(
            "Windows.Graphics.Capture.GraphicsCaptureItem",
        ))
    }
    .map_err(|error| {
        crate::CaptureError::Backend(format!(
            "Windows Graphics Capture is not available on this system: {error}"
        ))
    })?;

    unsafe {
        match source.kind {
            SourceKind::Monitor => {
                // The source rectangle's top-left corner is inside exactly one monitor.
                let point = POINT {
                    x: source.x.saturating_add(1),
                    y: source.y.saturating_add(1),
                };
                let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
                if monitor.is_invalid() {
                    return Err(crate::CaptureError::SourceNotFound(source.id.clone()));
                }
                factory.create_for_monitor(monitor)
            }
            SourceKind::Window => {
                let id = source
                    .id
                    .split_once(':')
                    .and_then(|(_, raw)| raw.parse::<u32>().ok())
                    .ok_or_else(|| crate::CaptureError::SourceNotFound(source.id.clone()))?;
                let window = HWND(id as usize as *mut c_void);
                if window.is_invalid() {
                    return Err(crate::CaptureError::SourceNotFound(source.id.clone()));
                }
                factory.create_for_window(window)
            }
        }
    }
    .map_err(|error| {
        crate::CaptureError::Backend(format!(
            "cannot capture `{}` with Windows Graphics Capture: {error}",
            source.title
        ))
    })
}

fn direct3d_device(device: &ID3D11Device) -> Result<IDirect3DDevice> {
    let dxgi: IDXGIDevice = device.cast().map_err(|error| {
        crate::CaptureError::Backend(format!("cannot get the DXGI device: {error}"))
    })?;
    let inspectable = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }.map_err(|error| {
        crate::CaptureError::Backend(format!("cannot create the WinRT D3D device: {error}"))
    })?;
    inspectable.cast().map_err(|error| {
        crate::CaptureError::Backend(format!("cannot get the WinRT D3D interface: {error}"))
    })
}

/// Copy one GPU texture into CPU memory as tightly packed RGBA.
fn read_texture(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    texture: &ID3D11Texture2D,
    desc: &mut D3D11_TEXTURE2D_DESC,
    staging: &mut Option<(ID3D11Texture2D, u32, u32)>,
) -> Option<Vec<u8>> {
    if desc.Width == 0 || desc.Height == 0 {
        return None;
    }
    let needs_new = match staging {
        Some((_, width, height)) => *width != desc.Width || *height != desc.Height,
        None => true,
    };
    if needs_new {
        let mut staging_desc = *desc;
        staging_desc.Usage = D3D11_USAGE_STAGING;
        staging_desc.BindFlags = 0;
        staging_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        staging_desc.MiscFlags = 0;
        let mut created: Option<ID3D11Texture2D> = None;
        unsafe { device.CreateTexture2D(&staging_desc, None, Some(&mut created)) }.ok()?;
        *staging = Some((created?, desc.Width, desc.Height));
    }
    let (staging_texture, _, _) = staging.as_ref()?;
    unsafe {
        context.CopyResource(staging_texture, texture);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        if context
            .Map(staging_texture, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .is_err()
        {
            return None;
        }
        let row = desc.Width as usize * 4;
        let mut data = vec![0u8; row * desc.Height as usize];
        let source = mapped.pData as *const u8;
        for y in 0..desc.Height as usize {
            let from = source.add(y * mapped.RowPitch as usize);
            let to = data.as_mut_ptr().add(y * row);
            std::ptr::copy_nonoverlapping(from, to, row);
        }
        context.Unmap(staging_texture, 0);
        // WGC frames are BGRA in practice; the encoder wants RGBA.
        if desc.Format == windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM {
            for pixel in data.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
        }
        Some(data)
    }
}
