//! Zero-dependency native Windows PCM audio playback (`winmm.dll` `waveOut`) for Live View `Listen`
//! (12 kHz 16-bit mono radio receive audio), with graceful fallback on other targets.

#[cfg(target_os = "windows")]
mod imp {
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::mpsc::{self, Sender};

    const WAVE_FORMAT_PCM: u16 = 1;
    const WAVE_MAPPER: u32 = 0xFFFF_FFFF;
    const WHDR_DONE: u32 = 0x0000_0001;

    #[repr(C)]
    struct WaveFormatEx {
        w_format_tag: u16,
        n_channels: u16,
        n_samples_per_sec: u32,
        n_avg_bytes_per_sec: u32,
        n_block_align: u16,
        w_bits_per_sample: u16,
        cb_size: u16,
    }

    #[repr(C)]
    struct WaveHdr {
        lp_data: *mut u8,
        dw_buffer_length: u32,
        dw_bytes_recorded: u32,
        dw_user: usize,
        dw_flags: u32,
        dw_loops: u32,
        lp_next: *mut WaveHdr,
        reserved: usize,
    }

    #[link(name = "winmm")]
    extern "system" {
        fn waveOutOpen(
            phwo: *mut *mut c_void,
            u_device_id: u32,
            pwfx: *const WaveFormatEx,
            dw_callback: usize,
            dw_instance: usize,
            fdw_open: u32,
        ) -> u32;
        fn waveOutPrepareHeader(hwo: *mut c_void, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveOutUnprepareHeader(hwo: *mut c_void, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveOutWrite(hwo: *mut c_void, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveOutReset(hwo: *mut c_void) -> u32;
        fn waveOutClose(hwo: *mut c_void) -> u32;
    }

    struct QueuedBlock {
        hdr: Box<WaveHdr>,
        _pcm: Box<[u8]>,
    }

    pub struct PcmPlayer {
        tx: Option<Sender<Vec<i16>>>,
    }

    impl PcmPlayer {
        pub fn start(sample_rate: u32) -> Self {
            let (tx, rx) = mpsc::channel::<Vec<i16>>();
            std::thread::Builder::new()
                .name("rustplug-winmm-audio".into())
                .spawn(move || unsafe {
                    let fmt = WaveFormatEx {
                        w_format_tag: WAVE_FORMAT_PCM,
                        n_channels: 1,
                        n_samples_per_sec: sample_rate,
                        n_avg_bytes_per_sec: sample_rate * 2,
                        n_block_align: 2,
                        w_bits_per_sample: 16,
                        cb_size: 0,
                    };
                    let mut hwo: *mut c_void = ptr::null_mut();
                    if waveOutOpen(&mut hwo, WAVE_MAPPER, &fmt, 0, 0, 0) != 0 || hwo.is_null() {
                        return;
                    }
                    let mut inflight: Vec<QueuedBlock> = Vec::new();
                    while let Ok(samples) = rx.recv() {
                        // Reclaim finished headers
                        let mut i = 0;
                        while i < inflight.len() {
                            if (inflight[i].hdr.dw_flags & WHDR_DONE) != 0 {
                                let mut b = inflight.swap_remove(i);
                                let _ = waveOutUnprepareHeader(
                                    hwo,
                                    &mut *b.hdr,
                                    std::mem::size_of::<WaveHdr>() as u32,
                                );
                            } else {
                                i += 1;
                            }
                        }
                        if inflight.len() > 48 || samples.is_empty() {
                            continue;
                        }
                        let mut bytes = Vec::with_capacity(samples.len() * 2);
                        for s in samples {
                            bytes.extend_from_slice(&s.to_le_bytes());
                        }
                        let mut pcm = bytes.into_boxed_slice();
                        let mut hdr = Box::new(WaveHdr {
                            lp_data: pcm.as_mut_ptr(),
                            dw_buffer_length: pcm.len() as u32,
                            dw_bytes_recorded: 0,
                            dw_user: 0,
                            dw_flags: 0,
                            dw_loops: 0,
                            lp_next: ptr::null_mut(),
                            reserved: 0,
                        });
                        let cb = std::mem::size_of::<WaveHdr>() as u32;
                        if waveOutPrepareHeader(hwo, &mut *hdr, cb) == 0 {
                            if waveOutWrite(hwo, &mut *hdr, cb) == 0 {
                                inflight.push(QueuedBlock { hdr, _pcm: pcm });
                            } else {
                                let _ = waveOutUnprepareHeader(hwo, &mut *hdr, cb);
                            }
                        }
                    }
                    let _ = waveOutReset(hwo);
                    for mut b in inflight {
                        let _ = waveOutUnprepareHeader(
                            hwo,
                            &mut *b.hdr,
                            std::mem::size_of::<WaveHdr>() as u32,
                        );
                    }
                    let _ = waveOutClose(hwo);
                })
                .ok();
            Self { tx: Some(tx) }
        }

        pub fn push(&self, samples: &[i16], volume: f32, muted: bool) {
            let Some(tx) = &self.tx else { return };
            if muted || samples.is_empty() {
                return;
            }
            let gain = volume.clamp(0.0, 1.5);
            let scaled: Vec<i16> = samples
                .iter()
                .map(|&s| ((s as f32 * gain).round().clamp(i16::MIN as f32, i16::MAX as f32)) as i16)
                .collect();
            let _ = tx.send(scaled);
        }

        #[allow(dead_code)]
        pub fn stop(&mut self) {
            self.tx = None;
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    pub struct PcmPlayer;

    impl PcmPlayer {
        pub fn start(_sample_rate: u32) -> Self {
            Self
        }
        pub fn push(&self, _samples: &[i16], _volume: f32, _muted: bool) {}
        #[allow(dead_code)]
        pub fn stop(&mut self) {}
    }
}

pub use imp::PcmPlayer;
