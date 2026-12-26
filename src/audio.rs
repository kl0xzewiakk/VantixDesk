//! Sound: records what the controlled PC plays, plays it on the controlling one.
//! Uncompressed 48 kHz stereo, about 1.5 Mbit/s, and nothing at all during silence.
use anyhow::Result;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;

const RATE: u32 = 48000;
fn format() -> WAVEFORMATEX {
    WAVEFORMATEX { wFormatTag: 1, nChannels: 2, nSamplesPerSec: RATE, nAvgBytesPerSec: RATE * 4, nBlockAlign: 4, wBitsPerSample: 16, cbSize: 0 }
}

unsafe fn client(loopback: bool) -> Result<IAudioClient> {
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = devices.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let c: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        let mut flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        if loopback {
            flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
        }
        c.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 1_000_000, 0, &format(), None)?;
        Ok(c)
    }
}

/// Runs until `stop`. Starts over when headphones are plugged in or the device changes.
pub fn record(stop: Arc<AtomicBool>, send: impl Fn(Vec<u8>)) {
    unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
    while !stop.load(Ordering::Relaxed) {
        let r = (|| -> Result<()> {
            unsafe {
                let c = client(true)?;
                let cap: IAudioCaptureClient = c.GetService()?;
                c.Start()?;
                while !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(10));
                    let mut pcm = Vec::new();
                    while cap.GetNextPacketSize()? > 0 {
                        let (mut p, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                        cap.GetBuffer(&mut p, &mut frames, &mut flags, None, None)?;
                        if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 == 0 {
                            pcm.extend_from_slice(std::slice::from_raw_parts(p, frames as usize * 4));
                        }
                        cap.ReleaseBuffer(frames)?;
                    }
                    if pcm.iter().any(|b| *b != 0) {
                        send(pcm);
                    }
                }
                let _ = c.Stop();
                Ok(())
            }
        })();
        if r.is_err() {
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

#[derive(Default)]
pub struct Player {
    pub buffer: Mutex<VecDeque<u8>>,
}

impl Player {
    pub fn push(&self, pcm: &[u8]) {
        let mut b = self.buffer.lock().unwrap();
        // Too far behind: skip ahead rather than let sound lag the picture.
        if b.len() > (RATE * 4 / 3) as usize {
            let extra = (b.len() - (RATE * 4 / 12) as usize) & !3;
            b.drain(..extra);
        }
        b.extend(&pcm[..pcm.len() & !3]);
    }

    pub fn run(self: Arc<Self>, stop: Arc<AtomicBool>) {
        unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
        while !stop.load(Ordering::Relaxed) {
            let r = (|| -> Result<()> {
                unsafe {
                    let c = client(false)?;
                    let out: IAudioRenderClient = c.GetService()?;
                    let size = c.GetBufferSize()?;
                    c.Start()?;
                    let mut playing = false;
                    while !stop.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(5));
                        // Keep only 40 ms queued in Windows.
                        let queued = c.GetCurrentPadding()?;
                        let want = (RATE / 25).min(size).saturating_sub(queued);
                        let mut b = self.buffer.lock().unwrap();
                        // Collect 60 ms before starting, to ride out uneven delivery.
                        if !playing && b.len() < (RATE * 4 * 6 / 100) as usize {
                            continue;
                        }
                        let n = want.min(b.len() as u32 / 4);
                        playing = !b.is_empty();
                        if n == 0 {
                            continue;
                        }
                        let p = out.GetBuffer(n)?;
                        for (i, v) in b.drain(..n as usize * 4).enumerate() {
                            *p.add(i) = v;
                        }
                        out.ReleaseBuffer(n, 0)?;
                    }
                    let _ = c.Stop();
                    Ok(())
                }
            })();
            if r.is_err() {
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    }
}
