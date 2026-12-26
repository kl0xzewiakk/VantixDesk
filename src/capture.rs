//! Screen capture through DXGI desktop duplication, and conversion to NV12 on the GPU.
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Display {
    /// Windows' device name, such as \\.\DISPLAY1. Stable while the screen is connected.
    pub id: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Display {
    pub fn primary(&self) -> bool {
        self.x == 0 && self.y == 0
    }
}

/// The mouse pointer is not part of the captured picture, so its shape travels separately.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CursorShape {
    pub width: u32,
    pub height: u32,
    pub hot_x: i32,
    pub hot_y: i32,
    #[serde(skip)]
    pub rgba: Vec<u8>,
}

fn outputs() -> Result<Vec<(IDXGIAdapter1, IDXGIOutput1, Display)>> {
    let mut found = Vec::new();
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        for a in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(a) else { break };
            for o in 0.. {
                let Ok(output) = adapter.EnumOutputs(o) else { break };
                let d = output.GetDesc()?;
                if !d.AttachedToDesktop.as_bool() {
                    continue;
                }
                let r = d.DesktopCoordinates;
                let len = d.DeviceName.iter().position(|c| *c == 0).unwrap_or(32);
                found.push((
                    adapter.clone(),
                    output.cast()?,
                    Display {
                        id: String::from_utf16_lossy(&d.DeviceName[..len]),
                        x: r.left,
                        y: r.top,
                        width: (r.right - r.left) as u32,
                        height: (r.bottom - r.top) as u32,
                    },
                ));
            }
        }
    }
    Ok(found)
}

pub fn displays() -> Vec<Display> {
    let mut v: Vec<_> = outputs().unwrap_or_default().into_iter().map(|o| o.2).collect();
    v.sort_by_key(|d| (!d.primary(), d.x, d.y));
    v
}

pub struct Capture {
    pub display: Display,
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    dup: IDXGIOutputDuplication,
    copy: ID3D11Texture2D,
    video: ID3D11VideoContext,
    video_device: ID3D11VideoDevice,
    processor: ID3D11VideoProcessor,
    enumerator: ID3D11VideoProcessorEnumerator,
    input: ID3D11VideoProcessorInputView,
    pool: Vec<(ID3D11Texture2D, ID3D11VideoProcessorOutputView)>,
    next: usize,
    /// Size of the encoded picture; always even.
    pub width: u32,
    pub height: u32,
    pub cursor: Option<CursorShape>,
    pub cursor_visible: bool,
}

pub enum Grab {
    /// The picture changed.
    Frame,
    /// Only the pointer moved or changed shape, or nothing happened.
    Nothing,
}

impl Capture {
    pub fn open(id: Option<&str>) -> Result<Self> {
        let mut all = outputs()?;
        let pos = id
            .and_then(|id| all.iter().position(|o| o.2.id == id))
            .or_else(|| all.iter().position(|o| o.2.primary()))
            .unwrap_or(0);
        if all.is_empty() {
            bail!("no screen is connected");
        }
        let (adapter, output, display) = all.swap_remove(pos);
        unsafe {
            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(
                &adapter.cast::<IDXGIAdapter>()?,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let device: ID3D11Device = device.context("no graphics device")?;
            let context: ID3D11DeviceContext = context.context("no graphics context")?;
            // Ahead of games and benchmarks, which would otherwise leave no time for the picture.
            if let Ok(d) = device.cast::<IDXGIDevice>() { let _ = d.SetGPUThreadPriority(7); }
            // The encoder uses the device from its own threads.
            let _ = context.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
            let dup = output.DuplicateOutput(&device)?;
            let desc = dup.GetDesc();
            let (raw_w, raw_h) = (desc.ModeDesc.Width, desc.ModeDesc.Height);
            // The captured texture is not rotated, even if the screen is.
            let turned = matches!(desc.Rotation, DXGI_MODE_ROTATION_ROTATE90 | DXGI_MODE_ROTATION_ROTATE270);
            let (tex_w, tex_h) = if turned { (raw_h, raw_w) } else { (raw_w, raw_h) };
            let (width, height) = (display.width & !1, display.height & !1);

            let texture = |w, h, format, bind| -> Result<ID3D11Texture2D> {
                let d = D3D11_TEXTURE2D_DESC {
                    Width: w,
                    Height: h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: format,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: bind,
                    ..Default::default()
                };
                let mut t = None;
                device.CreateTexture2D(&d, None, Some(&mut t))?;
                t.context("texture")
            };
            let rt = D3D11_BIND_RENDER_TARGET.0 as u32;
            let copy = texture(tex_w, tex_h, DXGI_FORMAT_B8G8R8A8_UNORM, rt | D3D11_BIND_SHADER_RESOURCE.0 as u32)?;

            let video_device: ID3D11VideoDevice = device.cast()?;
            let video: ID3D11VideoContext = context.cast()?;
            let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
                InputWidth: tex_w,
                InputHeight: tex_h,
                OutputFrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
                OutputWidth: width,
                OutputHeight: height,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_QUALITY,
            };
            let enumerator = video_device.CreateVideoProcessorEnumerator(&content)?;
            let processor = video_device.CreateVideoProcessor(&enumerator, 0)?;
            let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            let mut input = None;
            video_device.CreateVideoProcessorInputView(&copy, &enumerator, &in_desc, Some(&mut input))?;
            let mut pool = Vec::new();
            for _ in 0..6 {
                let t = texture(width, height, DXGI_FORMAT_NV12, rt)?;
                let out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                    ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                    ..Default::default()
                };
                let mut view = None;
                video_device.CreateVideoProcessorOutputView(&t, &enumerator, &out_desc, Some(&mut view))?;
                pool.push((t, view.context("output view")?));
            }
            // Full-range RGB in, BT.709 studio-range YCbCr out. The viewer's shader undoes exactly this.
            let rgb = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 };
            let bt709 = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: (1 << 2) | (1 << 4) };
            video.VideoProcessorSetStreamColorSpace(&processor, 0, &rgb);
            video.VideoProcessorSetOutputColorSpace(&processor, &bt709);
            video.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            let turn = match desc.Rotation {
                DXGI_MODE_ROTATION_ROTATE90 => Some(D3D11_VIDEO_PROCESSOR_ROTATION_90),
                DXGI_MODE_ROTATION_ROTATE180 => Some(D3D11_VIDEO_PROCESSOR_ROTATION_180),
                DXGI_MODE_ROTATION_ROTATE270 => Some(D3D11_VIDEO_PROCESSOR_ROTATION_270),
                _ => None,
            };
            if let Some(turn) = turn {
                video.VideoProcessorSetStreamRotation(&processor, 0, true, turn);
            }
            Ok(Self {
                display,
                device,
                context,
                dup,
                copy,
                video,
                video_device,
                processor,
                enumerator,
                input: input.context("input view")?,
                pool,
                next: 0,
                width,
                height,
                cursor: None,
                cursor_visible: true,
            })
        }
    }

    /// Waits for the screen to change. An error means the capture must be opened
    /// again: that is normal after a resolution change, a UAC prompt or a lock.
    pub fn grab(&mut self, wait_ms: u32) -> Result<Grab> {
        unsafe {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            if let Err(e) = self.dup.AcquireNextFrame(wait_ms, &mut info, &mut resource) {
                return if e.code() == DXGI_ERROR_WAIT_TIMEOUT { Ok(Grab::Nothing) } else { Err(e.into()) };
            }
            let result = self.take(&info, resource);
            let _ = self.dup.ReleaseFrame();
            result
        }
    }

    unsafe fn take(&mut self, info: &DXGI_OUTDUPL_FRAME_INFO, resource: Option<IDXGIResource>) -> Result<Grab> {
        unsafe {
            if info.LastMouseUpdateTime != 0 {
                self.cursor_visible = info.PointerPosition.Visible.as_bool();
            }
            if info.PointerShapeBufferSize > 0 {
                let mut data = vec![0u8; info.PointerShapeBufferSize as usize];
                let (mut used, mut shape) = (0, DXGI_OUTDUPL_POINTER_SHAPE_INFO::default());
                self.dup.GetFramePointerShape(data.len() as u32, data.as_mut_ptr().cast(), &mut used, &mut shape)?;
                self.cursor = Some(decode_cursor(&shape, &data));
            }
            if info.LastPresentTime == 0 {
                return Ok(Grab::Nothing);
            }
            let texture: ID3D11Texture2D = resource.ok_or_else(|| anyhow!("no picture"))?.cast()?;
            self.context.CopyResource(&self.copy, &texture);
            Ok(Grab::Frame)
        }
    }

    /// Converts the latest picture for the encoder.
    pub fn nv12(&mut self) -> Result<ID3D11Texture2D> {
        self.next = (self.next + 1) % self.pool.len();
        let (texture, view) = &self.pool[self.next];
        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: std::mem::ManuallyDrop::new(Some(self.input.clone())),
            ..Default::default()
        };
        let streams = [stream];
        let r = unsafe { self.video.VideoProcessorBlt(&self.processor, view, 0, &streams) };
        let [s] = streams;
        drop(std::mem::ManuallyDrop::into_inner(s.pInputSurface));
        r?;
        let _ = (&self.video_device, &self.enumerator); // keep alive for as long as the views
        Ok(texture.clone())
    }
}

/// Copies an NV12 texture to memory as tightly packed planes.
pub fn read_nv12(device: &ID3D11Device, context: &ID3D11DeviceContext, texture: &ID3D11Texture2D) -> Result<Vec<u8>> {
    unsafe {
        let mut d = D3D11_TEXTURE2D_DESC::default();
        texture.GetDesc(&mut d);
        d.Usage = D3D11_USAGE_STAGING;
        d.BindFlags = 0;
        d.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        d.MiscFlags = 0;
        let mut staging = None;
        device.CreateTexture2D(&d, None, Some(&mut staging))?;
        let staging: ID3D11Texture2D = staging.context("staging")?;
        context.CopyResource(&staging, texture);
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
        let (w, h, pitch) = (d.Width as usize, d.Height as usize, map.RowPitch as usize);
        let mut out = Vec::with_capacity(w * h * 3 / 2);
        for y in 0..h * 3 / 2 {
            out.extend_from_slice(std::slice::from_raw_parts((map.pData as *const u8).add(y * pitch), w));
        }
        context.Unmap(&staging, 0);
        Ok(out)
    }
}

fn decode_cursor(s: &DXGI_OUTDUPL_POINTER_SHAPE_INFO, data: &[u8]) -> CursorShape {
    let (w, pitch) = (s.Width as usize, s.Pitch as usize);
    let mono = s.Type == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0 as u32;
    let h = if mono { s.Height as usize / 2 } else { s.Height as usize };
    let mut rgba = vec![0u8; w * h * 4];
    let byte = |i: usize| data.get(i).copied().unwrap_or(0);
    for y in 0..h {
        for x in 0..w {
            let px = if mono {
                let bit = |row: usize| byte(row * pitch + x / 8) >> (7 - x % 8) & 1;
                match (bit(y), bit(y + h)) {
                    (0, 0) => [0, 0, 0, 255],
                    (0, _) => [255, 255, 255, 255],
                    (_, 0) => [0, 0, 0, 0],
                    // "Invert the screen": drawn as black, outlined below.
                    _ => [0, 0, 0, 254],
                }
            } else {
                let i = y * pitch + x * 4;
                let (b, g, r, a) = (byte(i), byte(i + 1), byte(i + 2), byte(i + 3));
                if s.Type == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR.0 as u32 {
                    match (a, b | g | r) {
                        (0, _) => [r, g, b, 255],
                        (_, 0) => [0, 0, 0, 0],
                        _ => [0, 0, 0, 254],
                    }
                } else {
                    [r, g, b, a]
                }
            };
            rgba[(y * w + x) * 4..][..4].copy_from_slice(&px);
        }
    }
    // Give inverting pointers (such as the text cursor) a white edge, so they show on dark areas.
    let inverted: Vec<usize> = (0..w * h).filter(|i| rgba[i * 4 + 3] == 254).collect();
    for i in inverted {
        let (x, y) = ((i % w) as i32, (i / w) as i32);
        for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
            let (nx, ny) = (x + dx, y + dy);
            if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                let n = (ny as usize * w + nx as usize) * 4;
                if rgba[n + 3] == 0 {
                    rgba[n..n + 4].copy_from_slice(&[255, 255, 255, 230]);
                }
            }
        }
    }
    CursorShape { width: w as u32, height: h as u32, hot_x: s.HotSpot.x, hot_y: s.HotSpot.y, rgba }
}
