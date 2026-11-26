use std::{mem::ManuallyDrop, os::windows::ffi::OsStrExt, path::Path};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        Media::MediaFoundation::*,
        System::{
            Com::StructuredStorage::{
                PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0, PropVariantClear,
                PropVariantToInt64,
            },
            Variant::VT_I8,
        },
        UI::WindowsAndMessaging::{PostMessageW, WM_APP},
    },
    core::{BOOL, Error, PCWSTR, Result, implement},
};

pub const MEDIA_EVENT: u32 = WM_APP + 1;
pub const PLAYING: isize = 1;
pub const PAUSED: isize = 2;
pub const ENDED: isize = 3;
pub const TICKS_PER_SECOND: i64 = 10_000_000;

#[implement(IMFPMediaPlayerCallback)]
struct Callback {
    owner: HWND,
    generation: usize,
}

impl IMFPMediaPlayerCallback_Impl for Callback_Impl {
    fn OnMediaPlayerEvent(&self, event: *const MFP_EVENT_HEADER) {
        let Some(event) = (unsafe { event.as_ref() }) else {
            return;
        };
        let code = match event.eEventType {
            MFP_EVENT_TYPE_ERROR
            | MFP_EVENT_TYPE_MEDIAITEM_CREATED
            | MFP_EVENT_TYPE_MEDIAITEM_SET
            | MFP_EVENT_TYPE_PLAY
            | MFP_EVENT_TYPE_PLAYBACK_ENDED
                if event.hrEvent.is_err() =>
            {
                event.hrEvent.0 as isize
            }
            MFP_EVENT_TYPE_PLAY => PLAYING,
            MFP_EVENT_TYPE_PAUSE if event.hrEvent.is_ok() => PAUSED,
            MFP_EVENT_TYPE_PLAYBACK_ENDED => ENDED,
            _ => return,
        };
        // Posted events carry no COM pointers and can safely outlive a replaced player.
        unsafe {
            let _ = PostMessageW(
                Some(self.owner),
                MEDIA_EVENT,
                WPARAM(self.generation),
                LPARAM(code),
            );
        }
    }
}

pub struct Player(IMFPMediaPlayer);

impl Player {
    pub fn open(path: &Path, owner: HWND, video: HWND, generation: usize) -> Result<Self> {
        let url: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        let callback: IMFPMediaPlayerCallback = Callback { owner, generation }.into();
        let mut player = None;
        unsafe {
            MFPCreateMediaPlayer(
                PCWSTR(url.as_ptr()),
                true,
                MFP_OPTION_NONE,
                &callback,
                Some(video),
                Some(&mut player),
            )?;
        }
        player
            .map(Self)
            .ok_or_else(|| Error::from_hresult(windows::Win32::Foundation::E_POINTER))
    }

    pub fn play(&self) -> Result<()> {
        unsafe { self.0.Play() }
    }

    pub fn pause(&self) -> Result<()> {
        unsafe { self.0.Pause() }
    }

    pub fn volume(&self, volume: f32) {
        unsafe {
            let _ = self.0.SetVolume(volume);
        }
    }

    pub fn has_video(&self) -> bool {
        unsafe {
            let mut selected = BOOL::default();
            self.0.GetMediaItem().is_ok_and(|item| {
                item.HasVideo(None, Some(&mut selected)).is_ok() && selected.as_bool()
            })
        }
    }

    pub fn update_video(&self) {
        unsafe {
            let _ = self.0.UpdateVideo();
        }
    }

    pub fn duration(&self) -> Option<i64> {
        let value = unsafe { self.0.GetDuration(&MFP_POSITIONTYPE_100NS) }.ok()?;
        read_time(value)
    }

    pub fn position(&self) -> Option<i64> {
        let value = unsafe { self.0.GetPosition(&MFP_POSITIONTYPE_100NS) }.ok()?;
        read_time(value)
    }

    pub fn seek(&self, position: i64) -> Result<()> {
        unsafe {
            self.0
                .SetPosition(&MFP_POSITIONTYPE_100NS, &time_variant(position))
        }
    }
}

pub(crate) fn time_variant(position: i64) -> PROPVARIANT {
    PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_I8,
                Anonymous: PROPVARIANT_0_0_0 { hVal: position },
                ..Default::default()
            }),
        },
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.Shutdown();
        }
    }
}

fn read_time(mut value: PROPVARIANT) -> Option<i64> {
    unsafe {
        let time = PropVariantToInt64(&value).ok();
        let _ = PropVariantClear(&mut value);
        time.filter(|ticks| *ticks >= 0)
    }
}
