use std::{
    array,
    collections::VecDeque,
    f32::consts::TAU,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    thread,
};

use windows::{
    Win32::{
        Foundation::E_INVALIDARG,
        Media::MediaFoundation::*,
        System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
    },
    core::{Error, GUID, PCWSTR, Result},
};

use crate::media::{TICKS_PER_SECOND, time_variant};

pub const BANDS: usize = 36;
pub type Levels = [f32; BANDS];
const N: usize = 2048;
const STREAM: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
type Frames = Arc<Mutex<VecDeque<(i64, Levels)>>>;

pub struct Spectrum {
    clock: SyncSender<i64>,
    frames: Frames,
    cancelled: Arc<AtomicBool>,
}

impl Spectrum {
    pub fn open(path: PathBuf) -> Self {
        let (clock, requests) = sync_channel(1);
        let frames = Frames::default();
        let cancelled = Arc::new(AtomicBool::new(false));
        let output = frames.clone();
        let cancel = cancelled.clone();
        thread::spawn(move || unsafe {
            if CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() {
                if MFStartup(MF_VERSION, MFSTARTUP_FULL).is_ok() {
                    let _ = decode(&path, requests, &output, &cancel);
                    let _ = MFShutdown();
                }
                CoUninitialize();
            }
        });
        Self {
            clock,
            frames,
            cancelled,
        }
    }

    pub fn at(&self, position: i64) -> Levels {
        let _ = self.clock.try_send(position);
        let frames = self.frames.lock().unwrap();
        frames
            .iter()
            .rev()
            .find(|(time, _)| *time <= position)
            .filter(|(time, _)| position - time < TICKS_PER_SECOND / 10)
            .map_or([0.; BANDS], |(_, levels)| *levels)
    }
}

impl Drop for Spectrum {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

fn decode(path: &Path, clock: Receiver<i64>, frames: &Frames, cancel: &AtomicBool) -> Result<()> {
    let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        let reader = MFCreateSourceReaderFromURL(PCWSTR(name.as_ptr()), None)?;
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        reader.SetStreamSelection(STREAM, true)?;
        let pcm = MFCreateMediaType()?;
        pcm.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        pcm.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        pcm.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        reader.SetCurrentMediaType(STREAM, None, &pcm)?;
        let mut analyzer = Analyzer::from_reader(&reader)?;
        let mut through = 0;
        let mut previous = 0;
        let mut ended = false;
        while let Ok(position) = clock.recv() {
            if position + TICKS_PER_SECOND / 8 < previous || position > through + TICKS_PER_SECOND {
                reader.SetCurrentPosition(&GUID::zeroed(), &time_variant(position))?;
                frames.lock().unwrap().clear();
                analyzer.pending.clear();
                through = position;
                ended = false;
            }
            previous = position;
            while !ended && through < position + TICKS_PER_SECOND / 2 {
                if cancel.load(Ordering::Relaxed) {
                    return Ok(());
                }
                let (mut flags, mut timestamp, mut sample) = (0, 0, None);
                reader.ReadSample(
                    STREAM,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut timestamp),
                    Some(&mut sample),
                )?;
                if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
                    return Ok(());
                }
                if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                    analyzer = Analyzer::from_reader(&reader)?;
                }
                if let Some(sample) = sample {
                    let buffer = sample.ConvertToContiguousBuffer()?;
                    let (mut ptr, mut bytes) = (std::ptr::null_mut(), 0);
                    buffer.Lock(&mut ptr, None, Some(&mut bytes))?;
                    if bytes > 0 && !ptr.is_null() {
                        let data = std::slice::from_raw_parts(ptr, bytes as usize);
                        if (timestamp - through).abs() > TICKS_PER_SECOND / 20 {
                            analyzer.pending.clear();
                        }
                        let new_frames = analyzer.analyze(timestamp, data);
                        through = timestamp + analyzer.ticks(data.len() / analyzer.stride);
                        let mut cache = frames.lock().unwrap();
                        cache.extend(new_frames);
                        while cache
                            .front()
                            .is_some_and(|(t, _)| *t < through - TICKS_PER_SECOND * 2)
                        {
                            cache.pop_front();
                        }
                    }
                    buffer.Unlock()?;
                } else {
                    through = through.max(timestamp);
                }
                ended = flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0;
            }
        }
    }
    Ok(())
}

struct Analyzer {
    rate: usize,
    stride: usize,
    hop: usize,
    pending: Vec<u8>,
    window: Vec<f32>,
    roots: Vec<(f32, f32)>,
    real: Vec<f32>,
    imag: Vec<f32>,
    ranges: [(usize, usize); BANDS],
}

impl Analyzer {
    fn from_reader(reader: &IMFSourceReader) -> Result<Self> {
        unsafe {
            let format = reader.GetCurrentMediaType(STREAM)?;
            let channels = format.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)? as usize;
            let rate = format.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)? as usize;
            if !(1..=32).contains(&channels)
                || !(8000..=384000).contains(&rate)
                || format.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE)? != 16
            {
                return Err(Error::from_hresult(E_INVALIDARG));
            }
            Ok(Self::new(rate, channels))
        }
    }

    fn new(rate: usize, channels: usize) -> Self {
        let ceiling = 16000_f32.min(rate as f32 / 2.);
        let bin = |edge: usize| {
            let hz = 45. * (ceiling / 45.).powf(edge as f32 / BANDS as f32);
            ((hz * N as f32 / rate as f32).round() as usize).clamp(1, N / 2)
        };
        Self {
            rate,
            stride: channels * 2,
            hop: (rate / 60).clamp(1, N),
            pending: Vec::new(),
            window: (0..N)
                .map(|i| 0.5 - 0.5 * (TAU * i as f32 / N as f32).cos())
                .collect(),
            roots: (0..N / 2)
                .map(|i| (-TAU * i as f32 / N as f32).sin_cos())
                .collect(),
            real: vec![0.; N],
            imag: vec![0.; N],
            ranges: array::from_fn(|b| (bin(b), bin(b + 1).max(bin(b) + 1))),
        }
    }

    fn ticks(&self, samples: usize) -> i64 {
        samples as i64 * TICKS_PER_SECOND / self.rate as i64
    }

    fn analyze(&mut self, timestamp: i64, bytes: &[u8]) -> Vec<(i64, Levels)> {
        let start = timestamp - self.ticks(self.pending.len() / self.stride);
        self.pending.extend_from_slice(bytes);
        let mut offset = 0;
        let mut result = Vec::new();
        while offset + N * self.stride <= self.pending.len() {
            let levels = self.transform(offset);
            result.push((start + self.ticks(offset / self.stride + N / 2), levels));
            offset += self.hop * self.stride;
        }
        self.pending.drain(..offset);
        result
    }

    fn transform(&mut self, offset: usize) -> Levels {
        let mut power = [0_f32; BANDS];
        for channel in (0..self.stride).step_by(2) {
            for i in 0..N {
                let at = offset + i * self.stride + channel;
                let sample = i16::from_le_bytes([self.pending[at], self.pending[at + 1]]);
                let reversed = i.reverse_bits() >> (usize::BITS - N.ilog2());
                self.real[reversed] = sample as f32 / 32768. * self.window[i];
                self.imag[reversed] = 0.;
            }
            let mut width = 2;
            while width <= N {
                let half = width / 2;
                for base in (0..N).step_by(width) {
                    for j in 0..half {
                        let a = base + j;
                        let b = a + half;
                        let (sin, cos) = self.roots[j * (N / width)];
                        let x = cos * self.real[b] - sin * self.imag[b];
                        let y = sin * self.real[b] + cos * self.imag[b];
                        self.real[b] = self.real[a] - x;
                        self.imag[b] = self.imag[a] - y;
                        self.real[a] += x;
                        self.imag[a] += y;
                    }
                }
                width *= 2;
            }
            for (band, &(lo, hi)) in self.ranges.iter().enumerate() {
                let energy = (lo..hi)
                    .map(|i| self.real[i].powi(2) + self.imag[i].powi(2))
                    .sum::<f32>();
                power[band] = power[band].max(energy);
            }
        }
        power.map(|p| {
            let amplitude = p.sqrt() * (4. / N as f32);
            ((20. * amplitude.max(1e-8).log10() + 52.) / 52.)
                .clamp(0., 1.)
                .powf(1.4)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_tones_light_distinct_bands_and_follow_loudness() {
        let tone = |hz: f32, gain: f32| {
            let pcm: Vec<_> = (0..N)
                .flat_map(|i| {
                    let value = ((TAU * hz * i as f32 / 48000.).sin() * gain) as i16;
                    [value.to_le_bytes(), (-value).to_le_bytes()].concat()
                })
                .collect();
            Analyzer::new(48000, 2).analyze(0, &pcm)[0].1
        };
        let peak = |v: &Levels| {
            v.iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(b.1))
                .unwrap()
                .0
        };
        let bass = tone(94., 25000.);
        let high = tone(6000., 25000.);
        assert!(peak(&bass) < 8 && peak(&high) > 27);
        assert!(bass[peak(&bass)] > tone(94., 1200.)[peak(&bass)] + 0.35);
        assert_eq!(tone(0., 0.), [0.; BANDS]);
    }
}
