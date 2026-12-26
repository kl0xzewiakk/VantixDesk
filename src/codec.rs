//! H.264 through Windows' Media Foundation: the graphics card's encoder when there is
//! one, Microsoft's software encoder otherwise, and Microsoft's decoder.
use crate::capture::read_nv12;
use anyhow::{Context, Result, bail};
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, Interface};

/// Call once on every thread that uses this module.
pub fn init_thread() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = MFStartup(MF_VERSION, MFSTARTUP_LITE);
    }
}

const FPS: u32 = 60;
fn pair(a: u32, b: u32) -> u64 {
    ((a as u64) << 32) | b as u64
}

pub struct Encoder {
    mft: IMFTransform,
    codec: Option<ICodecAPI>,
    events: Option<IMFMediaEventGenerator>, // hardware encoders are asynchronous
    _manager: Option<IMFDXGIDeviceManager>,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    credits: u32,
    pending: u32,
    time: i64,
    provides_samples: bool,
    out_size: u32,
    header: Vec<u8>,
    pub name: String,
    pub hardware: bool,
}

pub struct Packet {
    pub key: bool,
    pub data: Vec<u8>,
}

impl Encoder {
    pub fn new(device: &ID3D11Device, context: &ID3D11DeviceContext, w: u32, h: u32, bitrate: u32, allow_hw: bool) -> Result<Self> {
        if allow_hw {
            for (mft, name) in hardware_encoders() {
                match Self::set_up(mft, name, true, device, context, w, h, bitrate) {
                    Ok(e) => return Ok(e),
                    Err(e) => crate::log(&format!("hardware encoder not usable: {e:#}")),
                }
            }
        }
        let mft: IMFTransform = unsafe { CoCreateInstance(&CLSID_MSH264EncoderMFT, None, CLSCTX_INPROC_SERVER) }
            .context("this Windows has no H.264 encoder (N editions need the Media Feature Pack)")?;
        Self::set_up(mft, "Microsoft software encoder".into(), false, device, context, w, h, bitrate)
    }

    #[allow(clippy::too_many_arguments)]
    fn set_up(mft: IMFTransform, name: String, hardware: bool, device: &ID3D11Device, context: &ID3D11DeviceContext, w: u32, h: u32, bitrate: u32) -> Result<Self> {
        unsafe {
            let mut manager = None;
            let mut events = None;
            if hardware {
                let attrs = mft.GetAttributes()?;
                attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
                let mut token = 0;
                MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
                let m = manager.as_ref().context("device manager")?;
                m.ResetDevice(device, token)?;
                mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, m.as_raw() as usize)?;
                events = Some(mft.cast::<IMFMediaEventGenerator>()?);
            }
            let codec = mft.cast::<ICodecAPI>().ok();
            let set = |key: &GUID, v: VARIANT| codec.as_ref().is_some_and(|c| c.SetValue(key, &v).is_ok());
            set(&CODECAPI_AVEncCommonRateControlMode, VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32));
            set(&CODECAPI_AVEncCommonMeanBitRate, VARIANT::from(bitrate));
            set(&CODECAPI_AVLowLatencyMode, VARIANT::from(true));
            set(&CODECAPI_AVEncMPVDefaultBPictureCount, VARIANT::from(0u32));

            let out = MFCreateMediaType()?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
            out.SetUINT64(&MF_MT_FRAME_SIZE, pair(w, h))?;
            out.SetUINT64(&MF_MT_FRAME_RATE, pair(FPS, 1))?;
            out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
            out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
            if mft.SetOutputType(0, &out, 0).is_err() {
                out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32)?;
                mft.SetOutputType(0, &out, 0).context("output format")?;
            }
            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            input.SetUINT64(&MF_MT_FRAME_SIZE, pair(w, h))?;
            input.SetUINT64(&MF_MT_FRAME_RATE, pair(FPS, 1))?;
            input.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
            input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            mft.SetInputType(0, &input, 0).context("input format")?;
            // The stream is reliable and ordered, so key frames are only needed on request.
            set(&CODECAPI_AVEncMPVGOPSize, VARIANT::from(36000u32));

            let info = mft.GetOutputStreamInfo(0)?;
            let provides = info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32 != 0;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(Self {
                mft, codec, events, _manager: manager, device: device.clone(), context: context.clone(),
                credits: 0, pending: 0, time: 0, provides_samples: provides, out_size: info.cbSize.max(w * h * 3 / 2),
                header: Vec::new(), name, hardware,
            })
        }
    }

    pub fn set_bitrate(&self, bitrate: u32) {
        if let Some(c) = &self.codec {
            unsafe { let _ = c.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &VARIANT::from(bitrate)); }
        }
    }

    pub fn encode(&mut self, picture: &ID3D11Texture2D, key: bool) -> Result<Vec<Packet>> {
        unsafe {
            if key && let Some(c) = &self.codec {
                let _ = c.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1u32));
            }
            let buffer = if self.hardware {
                let b = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, picture, 0, false)?;
                b.SetCurrentLength(b.cast::<IMF2DBuffer>()?.GetContiguousLength()?)?;
                b
            } else {
                memory_buffer(&read_nv12(&self.device, &self.context, picture)?)?
            };
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            let step = 10_000_000 / FPS as i64;
            sample.SetSampleTime(self.time)?;
            sample.SetSampleDuration(step)?;
            self.time += step;

            let mut out = Vec::new();
            if self.events.is_some() {
                let start = Instant::now();
                while self.credits == 0 {
                    self.pump(&mut out)?;
                    if self.credits == 0 {
                        if start.elapsed() > Duration::from_secs(2) {
                            bail!("the encoder stopped responding");
                        }
                        std::thread::sleep(Duration::from_micros(300));
                    }
                }
                self.credits -= 1;
                self.mft.ProcessInput(0, &sample, 0)?;
                self.pending += 1;
                // Hand the picture on as soon as it is ready instead of with the next one.
                let start = Instant::now();
                while self.pending > 0 && start.elapsed() < Duration::from_millis(40) {
                    self.pump(&mut out)?;
                    if self.pending > 0 {
                        std::thread::sleep(Duration::from_micros(300));
                    }
                }
            } else {
                self.mft.ProcessInput(0, &sample, 0)?;
                while let Some(p) = self.output()? {
                    out.push(p);
                }
            }
            Ok(out)
        }
    }

    fn pump(&mut self, out: &mut Vec<Packet>) -> Result<()> {
        while let Some(events) = &self.events {
            let e = match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(e) => e,
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => break,
                Err(e) => return Err(e.into()),
            };
            let kind = MF_EVENT_TYPE(unsafe { e.GetType()? } as i32);
            if kind == METransformNeedInput {
                self.credits += 1;
            } else if kind == METransformHaveOutput {
                if let Some(p) = self.output()? {
                    self.pending = self.pending.saturating_sub(1);
                    out.push(p);
                }
            } else if kind == MEError {
                bail!("the encoder reported an error");
            }
        }
        Ok(())
    }

    fn output(&mut self) -> Result<Option<Packet>> {
        unsafe {
            for _ in 0..3 {
                let own = if self.provides_samples { None } else {
                    let s = MFCreateSample()?;
                    s.AddBuffer(&MFCreateMemoryBuffer(self.out_size)?)?;
                    Some(s)
                };
                let mut b = [MFT_OUTPUT_DATA_BUFFER { pSample: std::mem::ManuallyDrop::new(own), ..Default::default() }];
                let mut status = 0;
                let r = self.mft.ProcessOutput(0, &mut b, &mut status);
                let [mut b] = b;
                let sample = std::mem::ManuallyDrop::take(&mut b.pSample);
                drop(std::mem::ManuallyDrop::take(&mut b.pEvents));
                match r {
                    Ok(()) => {
                        let sample = sample.context("empty output")?;
                        let mut data = read_sample(&sample)?;
                        let key = has_nal(&data, 5);
                        if key && !has_nal(&data, 7) {
                            if self.header.is_empty() {
                                self.header = self.sequence_header();
                            }
                            data = [self.header.clone(), data].concat();
                        }
                        return Ok(Some(Packet { key, data }));
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        let t = self.mft.GetOutputAvailableType(0, 0)?;
                        self.mft.SetOutputType(0, &t, 0)?;
                    }
                    Err(e) => return Err(e.into()),
                }
            }
            Ok(None)
        }
    }

    fn sequence_header(&self) -> Vec<u8> {
        unsafe {
            let Ok(t) = self.mft.GetOutputCurrentType(0) else { return Vec::new() };
            let len = t.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).unwrap_or(0);
            let mut v = vec![0u8; len as usize];
            if t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut v, None).is_err() { v.clear(); }
            v
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            if let Ok(s) = self.mft.cast::<IMFShutdown>() { let _ = s.Shutdown(); }
        }
    }
}

fn hardware_encoders() -> Vec<(IMFTransform, String)> {
    let mut found = Vec::new();
    unsafe {
        let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
        let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_H264 };
        let (mut list, mut count) = (std::ptr::null_mut(), 0);
        if MFTEnumEx(MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER, Some(&input), Some(&output), &mut list, &mut count).is_err() || list.is_null() {
            return found;
        }
        for a in std::slice::from_raw_parts_mut(list, count as usize) {
            let Some(a) = a.take() else { continue };
            let mut name = [0u16; 128];
            let mut len = 0;
            let _ = a.GetString(&MFT_FRIENDLY_NAME_Attribute, &mut name, Some(&mut len));
            if let Ok(t) = a.ActivateObject::<IMFTransform>() {
                found.push((t, String::from_utf16_lossy(&name[..len as usize])));
            }
        }
        CoTaskMemFree(Some(list.cast()));
    }
    found
}

fn memory_buffer(data: &[u8]) -> Result<IMFMediaBuffer> {
    unsafe {
        let b = MFCreateMemoryBuffer(data.len() as u32)?;
        let mut p = std::ptr::null_mut();
        b.Lock(&mut p, None, None)?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
        b.Unlock()?;
        b.SetCurrentLength(data.len() as u32)?;
        Ok(b)
    }
}

fn read_sample(s: &IMFSample) -> Result<Vec<u8>> {
    unsafe {
        let b = s.ConvertToContiguousBuffer()?;
        let (mut p, mut len) = (std::ptr::null_mut(), 0);
        b.Lock(&mut p, None, Some(&mut len))?;
        let v = std::slice::from_raw_parts(p, len as usize).to_vec();
        b.Unlock()?;
        Ok(v)
    }
}

fn has_nal(data: &[u8], kind: u8) -> bool {
    data.windows(4).take(64 * 1024).any(|w| w[..3] == [0, 0, 1] && w[3] & 31 == kind)
}

/// A decoded picture: Y rows, then interleaved UV rows, `stride` bytes apart.
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub rows: u32,
    pub data: Vec<u8>,
}

pub struct Decoder {
    mft: IMFTransform,
    width: u32,
    height: u32,
    stride: u32,
    rows: u32,
    out_size: u32,
    time: i64,
}

impl Decoder {
    pub fn new(width: u32, height: u32) -> Result<Self> {
        unsafe {
            let mft: IMFTransform = CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER)
                .context("this Windows has no H.264 decoder (N editions need the Media Feature Pack)")?;
            if let Ok(a) = mft.GetAttributes() {
                let _ = a.SetUINT32(&MF_LOW_LATENCY, 1);
            }
            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            t.SetUINT64(&MF_MT_FRAME_SIZE, pair(width, height))?;
            mft.SetInputType(0, &t, 0)?;
            let mut d = Self { mft, width, height, stride: width, rows: height, out_size: 0, time: 0 };
            d.choose_output()?;
            d.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            d.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(d)
        }
    }

    fn choose_output(&mut self) -> Result<()> {
        unsafe {
            for i in 0.. {
                let t = self.mft.GetOutputAvailableType(0, i).context("the decoder offers no usable format")?;
                if t.GetGUID(&MF_MT_SUBTYPE)? != MFVideoFormat_NV12 { continue; }
                self.mft.SetOutputType(0, &t, 0)?;
                let size = t.GetUINT64(&MF_MT_FRAME_SIZE)?;
                self.rows = size as u32;
                self.stride = t.GetUINT32(&MF_MT_DEFAULT_STRIDE).unwrap_or((size >> 32) as u32);
                self.out_size = self.mft.GetOutputStreamInfo(0)?.cbSize.max(self.stride * self.rows * 3 / 2);
                return Ok(());
            }
        }
        unreachable!()
    }

    pub fn decode(&mut self, data: &[u8]) -> Result<Vec<Picture>> {
        let mut out = Vec::new();
        unsafe {
            let sample = MFCreateSample()?;
            sample.AddBuffer(&memory_buffer(data)?)?;
            sample.SetSampleTime(self.time)?;
            self.time += 166_667;
            if let Err(e) = self.mft.ProcessInput(0, &sample, 0) {
                if e.code() != MF_E_NOTACCEPTING { return Err(e.into()); }
                self.drain(&mut out)?;
                self.mft.ProcessInput(0, &sample, 0)?;
            }
            self.drain(&mut out)?;
        }
        Ok(out)
    }

    fn drain(&mut self, out: &mut Vec<Picture>) -> Result<()> {
        unsafe {
            loop {
                let s = MFCreateSample()?;
                s.AddBuffer(&MFCreateMemoryBuffer(self.out_size)?)?;
                let mut b = [MFT_OUTPUT_DATA_BUFFER { pSample: std::mem::ManuallyDrop::new(Some(s)), ..Default::default() }];
                let mut status = 0;
                let r = self.mft.ProcessOutput(0, &mut b, &mut status);
                let [mut b] = b;
                let sample = std::mem::ManuallyDrop::take(&mut b.pSample);
                drop(std::mem::ManuallyDrop::take(&mut b.pEvents));
                match r {
                    Ok(()) => {
                        let data = read_sample(&sample.context("empty picture")?)?;
                        if data.len() >= (self.stride * self.rows * 3 / 2) as usize && self.width <= self.stride && self.height <= self.rows {
                            out.push(Picture { width: self.width, height: self.height, stride: self.stride, rows: self.rows, data });
                        }
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => self.choose_output()?,
                    Err(e) => return Err(e.into()),
                }
            }
        }
    }
}
