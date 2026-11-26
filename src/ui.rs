use std::{
    cell::{Cell, RefCell},
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::PathBuf,
};

use windows::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::*,
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            LibraryLoader::GetModuleHandleW,
            SystemServices::{SS_CENTER, SS_ENDELLIPSIS, SS_NOPREFIX, SS_RIGHT},
        },
        UI::{
            Controls::*,
            Input::KeyboardAndMouse::{EnableWindow, GetKeyState, SetFocus, VK_CONTROL, VK_RETURN},
            Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP},
            WindowsAndMessaging::*,
        },
    },
    core::{Error, PCWSTR, Result, w},
};

use crate::{
    appearance::{self, TBM_GETPOS, dpi, scaled},
    artwork::{Metadata, MetadataReader},
    file_dialog,
    media::{self, Player, TICKS_PER_SECOND},
    playlist::{Playlist, file_name},
    spectrum::{BANDS, Levels, Spectrum},
};

const MAIN_CLASS: PCWSTR = w!("PlayLaist.Main");
const VIDEO_CLASS: PCWSTR = w!("PlayLaist.Video");
const OPEN_FILES: usize = 101;
const OPEN_FOLDER: usize = 102;
const QUEUE: usize = 103;
const PREVIOUS: usize = 104;
const PLAY_PAUSE: usize = 105;
const NEXT: usize = 106;
const TIMELINE: usize = 107;
const VOLUME: usize = 108;
const SHUFFLE: usize = 109;
const BRAND: usize = 110;
const QUEUE_CAPTION: usize = 111;
const TRACK_NAME: usize = 112;
const SPECTRUM: usize = 113;
const CLOCK: usize = 1;
const SPECTRUM_CLOCK: usize = 2;
const TIMELINE_STEPS: i64 = 10_000;
const FOOTER_HEIGHT: i32 = 178;

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Playback {
    #[default]
    Empty,
    Loading,
    Playing,
    Paused,
    Failed,
}

struct App {
    ui: Controls,
    queue: Playlist,
    player: Option<Player>,
    generation: usize,
    playback: Playback,
    has_video: bool,
    metadata_reader: MetadataReader,
    metadata: Metadata,
    spectrum: Option<Spectrum>,
    levels: Levels,
    peaks: Levels,
    volume: i64,
    duration: i64,
    position: i64,
    dragging: bool,
    detail: String,
}

impl App {
    fn new(ui: Controls) -> Self {
        let app = Self {
            ui,
            queue: Playlist::default(),
            player: None,
            generation: 0,
            playback: Playback::Empty,
            has_video: false,
            metadata_reader: MetadataReader::new(),
            metadata: Metadata::default(),
            spectrum: None,
            levels: [0.; BANDS],
            peaks: [0.; BANDS],
            volume: 70,
            duration: 0,
            position: 0,
            dragging: false,
            detail: String::new(),
        };
        set_slider(app.ui.volume, app.volume);
        app.refresh();
        app
    }

    fn load(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let shuffle = self.queue.shuffle();
        self.queue = match Playlist::from_paths(paths) {
            Ok(queue) if !queue.files().is_empty() => queue,
            Ok(_) => {
                self.set_detail("Tidak ada file musik atau video yang didukung.");
                return;
            }
            Err(error) => {
                self.set_detail(&format!("Folder atau file tidak bisa dibuka. {error}"));
                return;
            }
        };
        self.queue.set_shuffle(shuffle);
        self.ui.fill_queue(&self.queue);
        self.detail.clear();
        self.start_current();
    }

    fn start_current(&mut self) {
        while let Some(path) = self.queue.current().map(PathBuf::from) {
            self.generation = self.generation.wrapping_add(1);
            self.player = None;
            self.close_spectrum();
            self.has_video = false;
            self.metadata = Metadata::default();
            self.position = 0;
            self.duration = 0;
            self.dragging = false;
            self.playback = Playback::Loading;
            self.ui.select(self.queue.index());
            self.refresh();
            match Player::open(&path, self.ui.owner, self.ui.video, self.generation) {
                Ok(player) => {
                    player.volume(self.volume as f32 / 100.0);
                    self.player = Some(player);
                    break;
                }
                Err(error) => {
                    if !self.record_failure(error.code().0) {
                        break;
                    }
                }
            }
        }
    }

    fn record_failure(&mut self, code: i32) -> bool {
        let name = self.queue.current().map(file_name).unwrap_or_default();
        self.player = None;
        self.close_spectrum();
        self.has_video = false;
        self.playback = Playback::Failed;
        self.duration = 0;
        self.position = 0;
        self.dragging = false;
        let advanced = self.queue.fail_current();
        self.detail = if advanced {
            format!(
                "Dilewati karena gagal diputar · {name} (0x{:08X})",
                code as u32
            )
        } else {
            format!(
                "Tidak ada media yang bisa diputar · {name} (0x{:08X})",
                code as u32
            )
        };
        self.refresh();
        advanced
    }

    fn media_event(&mut self, generation: usize, code: isize) {
        if generation != self.generation || self.player.is_none() {
            return;
        }
        match code {
            media::PLAYING => {
                if let Some(player) = &self.player {
                    self.has_video = player.has_video();
                    self.duration = player.duration().unwrap_or_default();
                    player.volume(self.volume as f32 / 100.0);
                }
                if self.playback == Playback::Loading
                    && !self.has_video
                    && let Some(path) = self.queue.current()
                {
                    self.metadata_reader.read(generation, path.to_path_buf());
                    self.spectrum = Some(Spectrum::open(path.to_owned()));
                    self.ui.layout(true);
                    unsafe {
                        SetTimer(Some(self.ui.owner), SPECTRUM_CLOCK, 25, None);
                    }
                }
                self.playback = Playback::Playing;
                self.tick();
                self.refresh();
            }
            media::PAUSED => {
                self.playback = Playback::Paused;
                self.tick();
                self.refresh();
            }
            media::ENDED => {
                if self.queue.advance() {
                    self.start_current();
                }
            }
            error if error < 0 => {
                if self.record_failure(error as i32) {
                    self.start_current();
                }
            }
            _ => {}
        }
    }

    fn shift(&mut self, by: isize) {
        let moved = if by < 0 {
            self.queue.previous()
        } else {
            self.queue.advance()
        };
        if moved {
            self.detail.clear();
            self.start_current();
        }
    }

    fn toggle_shuffle(&mut self) {
        self.queue.set_shuffle(!self.queue.shuffle());
        self.refresh();
    }

    fn play_selection(&mut self) {
        let index = send(self.ui.queue, LB_GETCURSEL, 0, 0).0;
        if index >= 0 && self.queue.select(index as usize) {
            self.detail.clear();
            self.start_current();
        }
    }

    fn toggle(&mut self) {
        let result = match self.playback {
            Playback::Empty | Playback::Loading => return,
            Playback::Failed => {
                self.detail.clear();
                self.queue.select(self.queue.index());
                self.start_current();
                return;
            }
            Playback::Playing => self.player.as_ref().map(Player::pause),
            Playback::Paused => self.player.as_ref().map(Player::play),
        };
        if let Some(Err(error)) = result {
            self.set_detail(&format!("Kontrol pemutaran gagal. {error}"));
        }
    }

    fn scroll(&mut self, control: HWND, code: u32) {
        if control == self.ui.volume {
            self.volume = slider(self.ui.volume);
            if let Some(player) = &self.player {
                player.volume(self.volume as f32 / 100.0);
            }
            set_text(self.ui.volume_label, &format!("Volume {}%", self.volume));
        } else if control == self.ui.timeline && self.duration > 0 {
            let position =
                ((self.duration as i128 * slider(control) as i128) / TIMELINE_STEPS as i128) as i64;
            self.position = position;
            self.dragging = matches!(code, TB_THUMBTRACK | TB_THUMBPOSITION);
            self.show_times();
            if !self.dragging
                && let Some(player) = &self.player
            {
                if let Err(error) = player.seek(position) {
                    self.set_detail(&format!("Posisi pemutaran tidak bisa diubah. {error}"));
                }
            }
        }
    }

    fn close_spectrum(&mut self) {
        if self.spectrum.take().is_some() {
            unsafe {
                let _ = KillTimer(Some(self.ui.owner), SPECTRUM_CLOCK);
            }
            self.levels.fill(0.);
            self.peaks.fill(0.);
            self.ui.layout(false);
        }
    }

    fn animate_spectrum(&mut self) {
        if unsafe { IsIconic(self.ui.owner).as_bool() } {
            return;
        }
        let target = if self.playback == Playback::Playing {
            self.player
                .as_ref()
                .and_then(Player::position)
                .and_then(|pos| self.spectrum.as_ref().map(|s| s.at(pos)))
                .unwrap_or([0.; BANDS])
        } else {
            [0.; BANDS]
        };
        let mut changed = false;
        for (i, level) in target.into_iter().enumerate() {
            let next = level.max(self.levels[i] - 0.12);
            let peak = next.max(self.peaks[i] - 0.055);
            changed |= next != self.levels[i] || peak != self.peaks[i];
            self.levels[i] = next;
            self.peaks[i] = peak;
        }
        if changed {
            unsafe {
                let _ = InvalidateRect(Some(self.ui.spectrum), None, false);
            }
        }
    }

    fn tick(&mut self) {
        if let Some(metadata) = self.metadata_reader.take(self.generation) {
            self.metadata = metadata;
            self.refresh_track();
            unsafe {
                let _ = InvalidateRect(Some(self.ui.video), None, false);
            }
        }
        if self.dragging || !matches!(self.playback, Playback::Playing | Playback::Paused) {
            return;
        }
        if let Some(player) = &self.player {
            self.position = player.position().unwrap_or(self.position);
            if self.duration == 0 {
                self.duration = player.duration().unwrap_or_default();
                self.enable_timeline();
            }
            self.sync_timeline();
        }
    }

    fn set_detail(&mut self, detail: &str) {
        self.detail = detail.into();
        set_text(self.ui.detail, detail);
    }

    fn refresh(&self) {
        let name = self.queue.current().map(file_name);
        let caption = name
            .as_ref()
            .map_or_else(|| "PlayLaist".into(), |name| format!("PlayLaist — {name}"));
        set_text(self.ui.owner, &caption);
        self.refresh_track();
        set_text(self.ui.detail, &self.detail);
        set_text(
            self.ui.toggle,
            if self.playback == Playback::Playing {
                "Jeda"
            } else {
                "Putar"
            },
        );
        unsafe {
            SetWindowLongPtrW(
                self.ui.shuffle,
                GWLP_USERDATA,
                self.queue.shuffle() as isize,
            );
            let _ = EnableWindow(self.ui.previous, self.queue.can_go_back());
            let _ = EnableWindow(self.ui.next, self.queue.can_advance());
            let _ = EnableWindow(
                self.ui.toggle,
                !matches!(self.playback, Playback::Empty | Playback::Loading),
            );
            let _ = InvalidateRect(Some(self.ui.video), None, false);
        }
        set_text(
            self.ui.shuffle,
            if self.queue.shuffle() {
                "Shuffle aktif"
            } else {
                "Shuffle nonaktif"
            },
        );
        self.enable_timeline();
        self.sync_timeline();
    }

    fn refresh_track(&self) {
        let path = self.queue.current();
        let title = self
            .metadata
            .title
            .as_deref()
            .or_else(|| {
                path.and_then(|path| path.file_stem())
                    .and_then(|stem| stem.to_str())
            })
            .unwrap_or("Belum ada media");
        let subtitle = match (&self.metadata.artist, &self.metadata.album) {
            (Some(artist), Some(album)) if artist != album => format!("{artist} · {album}"),
            (Some(artist), _) | (_, Some(artist)) => artist.clone(),
            _ => path
                .and_then(|path| path.extension())
                .and_then(|ext| ext.to_str())
                .unwrap_or_default()
                .to_uppercase(),
        };
        set_text(self.ui.track, title);
        set_text(self.ui.subtitle, &subtitle);
    }

    fn enable_timeline(&self) {
        let enabled =
            self.duration > 0 && matches!(self.playback, Playback::Playing | Playback::Paused);
        unsafe {
            let _ = EnableWindow(self.ui.timeline, enabled);
        }
    }

    fn sync_timeline(&self) {
        let progress = if self.duration > 0 {
            (self.position.clamp(0, self.duration) as i128 * TIMELINE_STEPS as i128
                / self.duration as i128) as i64
        } else {
            0
        };
        set_slider(self.ui.timeline, progress);
        self.show_times();
    }

    fn show_times(&self) {
        set_text(self.ui.elapsed, &format_time(self.position));
        set_text(
            self.ui.duration,
            &if self.duration > 0 {
                format_time(self.duration)
            } else {
                "–:––".into()
            },
        );
    }

    fn draw_video(&self, hdc: HDC, area: RECT) {
        if self.has_video
            && let Some(player) = &self.player
        {
            player.update_video();
            return;
        }
        let hint = match self.playback {
            Playback::Empty => Some("Seret file atau folder ke sini"),
            Playback::Loading => Some("Membuka media…"),
            Playback::Failed => Some("Media gagal diputar"),
            _ => None,
        };
        appearance::artwork(
            hdc,
            area,
            self.ui.dpi,
            self.metadata.cover.as_ref(),
            hint,
            self.ui.body,
        );
    }
}

struct Controls {
    owner: HWND,
    brand: HWND,
    open: HWND,
    folder: HWND,
    video: HWND,
    spectrum: HWND,
    queue_label: HWND,
    queue: HWND,
    active_row: Cell<Option<usize>>,
    track: HWND,
    subtitle: HWND,
    elapsed: HWND,
    timeline: HWND,
    duration: HWND,
    previous: HWND,
    toggle: HWND,
    next: HWND,
    shuffle: HWND,
    volume_label: HWND,
    volume: HWND,
    detail: HWND,
    body: HFONT,
    heading: HFONT,
    brand_font: HFONT,
    dpi: i32,
}

impl Controls {
    fn new(owner: HWND, instance: HINSTANCE) -> Result<Self> {
        let button = |caption, id| {
            child(
                owner,
                instance,
                w!("BUTTON"),
                caption,
                WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
                id,
            )
        };
        let label = |caption, style, id| child(owner, instance, w!("STATIC"), caption, style, id);
        let trackbar = |id, max| -> Result<HWND> {
            let handle = child(
                owner,
                instance,
                w!("msctls_trackbar32"),
                w!(""),
                WS_TABSTOP | WINDOW_STYLE(TBS_NOTICKS),
                id,
            )?;
            send(handle, TBM_SETRANGEMAX, 1, max);
            send(
                handle,
                TBM_SETLINESIZE,
                0,
                if id == TIMELINE { 100 } else { 5 },
            );
            send(
                handle,
                TBM_SETPAGESIZE,
                0,
                if id == TIMELINE { 500 } else { 10 },
            );
            Ok(handle)
        };
        let dpi = dpi(owner);
        let ellipsis = WINDOW_STYLE(SS_NOPREFIX.0 | SS_ENDELLIPSIS.0);
        let controls = Self {
            owner,
            brand: label(w!("PlayLaist"), WINDOW_STYLE(SS_NOPREFIX.0), BRAND)?,
            open: button(w!("Buka file…"), OPEN_FILES)?,
            folder: button(w!("Buka folder…"), OPEN_FOLDER)?,
            video: child(owner, instance, VIDEO_CLASS, w!(""), WINDOW_STYLE(0), 0)?,
            spectrum: child(
                owner,
                instance,
                VIDEO_CLASS,
                w!("Spektrum frekuensi"),
                WINDOW_STYLE(0),
                SPECTRUM,
            )?,
            queue_label: label(w!("Antrean"), WINDOW_STYLE(SS_NOPREFIX.0), QUEUE_CAPTION)?,
            queue: child(
                owner,
                instance,
                w!("LISTBOX"),
                w!(""),
                WS_TABSTOP
                    | WS_VSCROLL
                    | WINDOW_STYLE(
                        (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS)
                            as u32,
                    ),
                QUEUE,
            )?,
            active_row: Cell::new(None),
            track: label(w!(""), ellipsis, TRACK_NAME)?,
            subtitle: label(w!(""), ellipsis, 0)?,
            elapsed: label(w!("0:00"), WINDOW_STYLE(SS_CENTER.0), 0)?,
            timeline: trackbar(TIMELINE, TIMELINE_STEPS as isize)?,
            duration: label(w!("–:––"), WINDOW_STYLE(SS_CENTER.0), 0)?,
            previous: button(w!("Sebelumnya"), PREVIOUS)?,
            toggle: button(w!("Putar"), PLAY_PAUSE)?,
            next: button(w!("Berikutnya"), NEXT)?,
            shuffle: button(w!("Shuffle aktif"), SHUFFLE)?,
            volume_label: label(w!("Volume 70%"), WINDOW_STYLE(SS_RIGHT.0), 0)?,
            volume: trackbar(VOLUME, 100)?,
            detail: label(w!(""), ellipsis, 0)?,
            body: font(dpi, 15, FW_NORMAL),
            heading: font(dpi, 29, FW_SEMIBOLD),
            brand_font: font(dpi, 28, FW_BOLD),
            dpi,
        };
        for control in [
            controls.open,
            controls.folder,
            controls.queue_label,
            controls.queue,
            controls.elapsed,
            controls.duration,
            controls.previous,
            controls.toggle,
            controls.next,
            controls.shuffle,
            controls.subtitle,
            controls.volume_label,
            controls.detail,
        ] {
            send(control, WM_SETFONT, controls.body.0 as usize, 0);
        }
        send(
            controls.brand,
            WM_SETFONT,
            controls.brand_font.0 as usize,
            0,
        );
        send(controls.track, WM_SETFONT, controls.heading.0 as usize, 0);
        Ok(controls)
    }

    fn layout(&self, show_spectrum: bool) {
        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(self.owner, &mut client);
        }
        let scale = |value| scaled(value, self.dpi);
        let place = |control, x, y, width: i32, height: i32| unsafe {
            let _ = MoveWindow(control, x, y, width.max(1), height.max(1), false);
        };
        let gap = scale(26);
        let gutter = scale(22);
        let content_width = client.right - 2 * gap;
        let stage_top = scale(77);
        let footer_top = (client.bottom - scale(FOOTER_HEIGHT)).max(stage_top);
        let stage_height = footer_top - stage_top - scale(18);
        let queue_width = (content_width / 3).clamp(scale(225), scale(355));
        let video_width = content_width - queue_width - gutter;
        let queue_x = gap + video_width + gutter;
        place(self.brand, gap, scale(21), scale(180), scale(40));
        place(
            self.open,
            client.right - gap - scale(248),
            scale(19),
            scale(112),
            scale(40),
        );
        place(
            self.folder,
            client.right - gap - scale(126),
            scale(19),
            scale(126),
            scale(40),
        );
        let meter_height = if show_spectrum {
            scale(85).min(stage_height / 4)
        } else {
            0
        };
        place(
            self.video,
            gap,
            stage_top,
            video_width,
            stage_height - meter_height,
        );
        place(
            self.spectrum,
            gap,
            stage_top + stage_height - meter_height,
            video_width,
            meter_height,
        );
        unsafe {
            let _ = ShowWindow(
                self.spectrum,
                if show_spectrum { SW_SHOWNA } else { SW_HIDE },
            );
        }
        place(self.queue_label, queue_x, stage_top, queue_width, scale(22));
        place(
            self.queue,
            queue_x,
            stage_top + scale(29),
            queue_width,
            stage_height - scale(29),
        );
        place(
            self.track,
            gap,
            footer_top + scale(10),
            content_width,
            scale(38),
        );
        place(
            self.subtitle,
            gap,
            footer_top + scale(47),
            content_width,
            scale(20),
        );

        let time_top = footer_top + scale(67);
        let time_width = scale(58);
        place(
            self.elapsed,
            gap,
            time_top + scale(4),
            time_width,
            scale(22),
        );
        place(
            self.timeline,
            gap + time_width,
            time_top,
            content_width - 2 * time_width,
            scale(28),
        );
        place(
            self.duration,
            client.right - gap - time_width,
            time_top + scale(4),
            time_width,
            scale(22),
        );

        let buttons_top = footer_top + scale(101);
        place(self.previous, gap, buttons_top, scale(104), scale(42));
        place(
            self.toggle,
            gap + scale(112),
            buttons_top,
            scale(90),
            scale(42),
        );
        place(
            self.next,
            gap + scale(210),
            buttons_top,
            scale(102),
            scale(42),
        );
        place(
            self.shuffle,
            gap + scale(324),
            buttons_top,
            scale(144),
            scale(42),
        );
        place(
            self.volume_label,
            client.right - gap - scale(182),
            buttons_top + scale(12),
            scale(84),
            scale(22),
        );
        place(
            self.volume,
            client.right - gap - scale(90),
            buttons_top + scale(7),
            scale(90),
            scale(28),
        );
        place(
            self.detail,
            gap,
            footer_top + scale(150),
            content_width,
            scale(22),
        );
        unsafe {
            let _ = RedrawWindow(
                Some(self.owner),
                None,
                None,
                RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
            );
        }
    }

    fn fill_queue(&self, queue: &Playlist) {
        send(self.queue, WM_SETREDRAW, 0, 0);
        send(self.queue, LB_RESETCONTENT, 0, 0);
        self.active_row.set(None);
        for path in queue.files() {
            let name: Vec<_> = file_name(path).encode_utf16().chain([0]).collect();
            send(self.queue, LB_ADDSTRING, 0, name.as_ptr() as isize);
        }
        send(self.queue, WM_SETREDRAW, 1, 0);
        set_text(
            self.queue_label,
            &format!("Antrean · {} file", queue.files().len()),
        );
        unsafe {
            let _ = InvalidateRect(Some(self.queue), None, true);
        }
    }

    fn select(&self, index: usize) {
        if let Some(previous) = self.active_row.replace(Some(index)) {
            send(self.queue, LB_SETITEMDATA, previous, 0);
        }
        send(self.queue, LB_SETITEMDATA, index, 1);
        send(self.queue, LB_SETCURSEL, index, 0);
        unsafe {
            let _ = InvalidateRect(Some(self.queue), None, false);
        }
    }
}

impl Drop for Controls {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.body.into());
            let _ = DeleteObject(self.heading.into());
            let _ = DeleteObject(self.brand_font.into());
        }
    }
}

pub fn run() -> Result<()> {
    unsafe {
        let _ = SetProcessDPIAware();
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    }
    let result = run_window();
    with_app(|slot| *slot = None);
    unsafe { CoUninitialize() };
    result
}

fn run_window() -> Result<()> {
    unsafe {
        if !InitCommonControlsEx(&INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_BAR_CLASSES,
        })
        .as_bool()
        {
            return Err(Error::from_thread());
        }
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let cursor = LoadCursorW(None, IDC_ARROW)?;
        let main = WNDCLASSW {
            hInstance: instance,
            hCursor: cursor,
            hIcon: LoadIconW(None, IDI_APPLICATION)?,
            lpszClassName: MAIN_CLASS,
            lpfnWndProc: Some(main_proc),
            ..Default::default()
        };
        let video = WNDCLASSW {
            hInstance: instance,
            hCursor: cursor,
            lpszClassName: VIDEO_CLASS,
            lpfnWndProc: Some(video_proc),
            ..Default::default()
        };
        if RegisterClassW(&main) == 0 || RegisterClassW(&video) == 0 {
            return Err(Error::from_thread());
        }
        let owner = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            MAIN_CLASS,
            w!("PlayLaist"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            None,
            None,
            Some(instance),
            None,
        )?;
        appearance::decorate_title_bar(owner);
        let controls = match Controls::new(owner, instance) {
            Ok(controls) => controls,
            Err(error) => {
                let _ = DestroyWindow(owner);
                return Err(error);
            }
        };
        let dpi = controls.dpi;
        with_app(|slot| *slot = Some(App::new(controls)));
        let mut work = RECT::default();
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut work as *mut RECT).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )?;
        let width = scaled(1060, dpi).min(work.right - work.left);
        let height = scaled(730, dpi).min(work.bottom - work.top);
        MoveWindow(
            owner,
            work.left + (work.right - work.left - width) / 2,
            work.top + (work.bottom - work.top - height) / 2,
            width,
            height,
            false,
        )?;
        DragAcceptFiles(owner, true);
        SetTimer(Some(owner), CLOCK, 200, None);
        let _ = ShowWindow(owner, SW_SHOW);
        with_app(|slot| {
            if let Some(app) = slot {
                let _ = SetFocus(Some(app.ui.open));
                app.load(std::env::args_os().skip(1).map(PathBuf::from).collect());
            }
        });

        let mut message = MSG::default();
        loop {
            match GetMessageW(&mut message, None, 0, 0).0 {
                -1 => return Err(Error::from_thread()),
                0 => return Ok(()),
                _ => {}
            }
            if !shortcut(owner, &message) && !IsDialogMessageW(owner, &message).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}

pub fn startup_error(error: &Error) {
    let text: Vec<_> = format!("PlayLaist tidak bisa dibuka.\n{error}")
        .encode_utf16()
        .chain([0])
        .collect();
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            w!("PlayLaist"),
            MB_OK | MB_ICONERROR,
        );
    }
}

unsafe extern "system" fn main_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_COMMAND => {
            let id = wparam.0 & 0xffff;
            let notification = (wparam.0 >> 16) as u32;
            if matches!(id, OPEN_FILES | OPEN_FOLDER) {
                let result = file_dialog::choose(hwnd, id == OPEN_FOLDER);
                with_app(|slot| {
                    if let Some(app) = slot {
                        match result {
                            Ok(paths) => app.load(paths),
                            Err(error) => {
                                app.set_detail(&format!("Pemilih file gagal dibuka. {error}"))
                            }
                        }
                    }
                });
            } else {
                with_app(|slot| {
                    if let Some(app) = slot {
                        match id {
                            PREVIOUS => app.shift(-1),
                            PLAY_PAUSE => app.toggle(),
                            NEXT => app.shift(1),
                            SHUFFLE => app.toggle_shuffle(),
                            QUEUE if notification == LBN_DBLCLK => app.play_selection(),
                            _ => {}
                        }
                    }
                });
            }
        }
        WM_HSCROLL => with_app(|slot| {
            if let Some(app) = slot {
                let control = HWND(lparam.0 as _);
                app.scroll(control, (wparam.0 & 0xffff) as u32);
                if control == app.ui.timeline || control == app.ui.volume {
                    unsafe {
                        let _ = InvalidateRect(Some(control), None, false);
                    }
                }
            }
        }),
        WM_DROPFILES => {
            let paths = dropped_files(HDROP(wparam.0 as _));
            with_app(|slot| {
                if let Some(app) = slot {
                    app.load(paths);
                }
            });
        }
        WM_SIZE => with_app(|slot| {
            if let Some(app) = slot {
                if wparam.0 != SIZE_MINIMIZED as usize {
                    app.ui.layout(app.spectrum.is_some());
                    if app.has_video
                        && let Some(player) = &app.player
                    {
                        player.update_video();
                    }
                }
            }
        }),
        WM_GETMINMAXINFO => unsafe {
            let info = &mut *(lparam.0 as *mut MINMAXINFO);
            let dpi = dpi(hwnd);
            info.ptMinTrackSize.x = scaled(750, dpi);
            info.ptMinTrackSize.y = scaled(490, dpi);
        },
        WM_ERASEBKGND => unsafe {
            let dc = HDC(wparam.0 as _);
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            let edge = client.bottom - scaled(FOOTER_HEIGHT, dpi(hwnd));
            appearance::fill(
                dc,
                &RECT {
                    bottom: edge,
                    ..client
                },
                appearance::WINDOW,
            );
            appearance::fill(
                dc,
                &RECT {
                    top: edge,
                    ..client
                },
                appearance::FOOTER,
            );
            return LRESULT(1);
        },
        WM_CTLCOLORSTATIC => unsafe {
            let dc = HDC(wparam.0 as _);
            let id = GetDlgCtrlID(HWND(lparam.0 as _)) as usize;
            let (foreground, background) = match id {
                BRAND => (appearance::ACCENT, appearance::WINDOW),
                QUEUE_CAPTION => (appearance::TEXT, appearance::WINDOW),
                TRACK_NAME => (appearance::TEXT, appearance::FOOTER),
                _ => (appearance::MUTED, appearance::FOOTER),
            };
            appearance::use_text_color(dc, foreground);
            return LRESULT(appearance::solid_brush(dc, background).0 as isize);
        },
        WM_CTLCOLORLISTBOX => {
            let dc = HDC(wparam.0 as _);
            return LRESULT(appearance::solid_brush(dc, appearance::QUEUE).0 as isize);
        }
        WM_MEASUREITEM if wparam.0 == QUEUE => unsafe {
            let measure = &mut *(lparam.0 as *mut MEASUREITEMSTRUCT);
            measure.itemHeight = scaled(40, dpi(hwnd)) as u32;
            return LRESULT(1);
        },
        WM_DRAWITEM => unsafe {
            let draw = &*(lparam.0 as *const DRAWITEMSTRUCT);
            let id = draw.CtlID as usize;
            match id {
                QUEUE => appearance::queue_row(draw),
                OPEN_FILES | OPEN_FOLDER | PREVIOUS | PLAY_PAUSE | NEXT | SHUFFLE => {
                    appearance::button(
                        draw,
                        id == PLAY_PAUSE,
                        id == SHUFFLE,
                        matches!(id, OPEN_FILES | OPEN_FOLDER),
                    );
                }
                _ => return DefWindowProcW(hwnd, message, wparam, lparam),
            }
            return LRESULT(1);
        },
        WM_NOTIFY if matches!(wparam.0, TIMELINE | VOLUME) => unsafe {
            let header = &*(lparam.0 as *const NMHDR);
            if header.code == NM_CUSTOMDRAW {
                let draw = &*(lparam.0 as *const NMCUSTOMDRAW);
                if draw.dwDrawStage == CDDS_PREPAINT {
                    appearance::slider(draw);
                    return LRESULT(CDRF_SKIPDEFAULT as isize);
                }
            }
        },
        WM_TIMER if wparam.0 == CLOCK => with_app(|slot| {
            if let Some(app) = slot {
                app.tick();
            }
        }),
        WM_TIMER if wparam.0 == SPECTRUM_CLOCK => with_app(|slot| {
            if let Some(app) = slot {
                app.animate_spectrum();
            }
        }),
        media::MEDIA_EVENT => with_app(|slot| {
            if let Some(app) = slot {
                app.media_event(wparam.0, lparam.0);
            }
        }),
        WM_CLOSE => {
            with_app(|slot| {
                if let Some(app) = slot {
                    app.player = None;
                }
            });
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
    LRESULT(0)
}

unsafe extern "system" fn video_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_PAINT {
        unsafe {
            let mut paint = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut paint);
            let mut area = RECT::default();
            let _ = GetClientRect(hwnd, &mut area);
            APP.with(|cell| {
                if let Ok(slot) = cell.try_borrow()
                    && let Some(app) = slot.as_ref()
                {
                    if hwnd == app.ui.spectrum {
                        appearance::spectrum(hdc, area, app.ui.dpi, &app.levels, &app.peaks);
                    } else {
                        app.draw_video(hdc, area);
                    }
                }
            });
            let _ = EndPaint(hwnd, &paint);
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

fn shortcut(owner: HWND, message: &MSG) -> bool {
    if message.message != WM_KEYDOWN {
        return false;
    }
    if message.wParam.0 == VK_RETURN.0 as usize
        && unsafe { GetDlgCtrlID(message.hwnd) } == QUEUE as i32
    {
        send(owner, WM_COMMAND, QUEUE | ((LBN_DBLCLK as usize) << 16), 0);
        return true;
    }
    if unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0 {
        let command = match message.wParam.0 as u8 {
            b'O' => OPEN_FILES,
            b'F' => OPEN_FOLDER,
            _ => return false,
        };
        send(owner, WM_COMMAND, command, 0);
        return true;
    }
    false
}

fn dropped_files(drop: HDROP) -> Vec<PathBuf> {
    unsafe {
        let count = DragQueryFileW(drop, u32::MAX, None);
        let paths = (0..count)
            .filter_map(|index| {
                let length = DragQueryFileW(drop, index, None);
                let mut path = vec![0; length as usize + 1];
                let copied = DragQueryFileW(drop, index, Some(&mut path)) as usize;
                (copied > 0).then(|| PathBuf::from(OsString::from_wide(&path[..copied])))
            })
            .collect();
        DragFinish(drop);
        paths
    }
}

fn child(
    owner: HWND,
    instance: HINSTANCE,
    class: PCWSTR,
    title: PCWSTR,
    style: WINDOW_STYLE,
    id: usize,
) -> Result<HWND> {
    unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            title,
            WS_CHILD | WS_VISIBLE | style,
            0,
            0,
            0,
            0,
            Some(owner),
            Some(HMENU(id as _)),
            Some(instance),
            None,
        )
    }
}

fn with_app(action: impl FnOnce(&mut Option<App>)) {
    APP.with(|cell| {
        if let Ok(mut app) = cell.try_borrow_mut() {
            action(&mut app);
        }
    });
}

fn send(control: HWND, message: u32, wparam: usize, lparam: isize) -> LRESULT {
    unsafe { SendMessageW(control, message, Some(WPARAM(wparam)), Some(LPARAM(lparam))) }
}

fn slider(control: HWND) -> i64 {
    send(control, TBM_GETPOS, 0, 0).0 as i64
}

fn set_slider(control: HWND, position: i64) {
    if slider(control) != position {
        send(control, TBM_SETPOS, 1, position as isize);
        unsafe {
            let _ = InvalidateRect(Some(control), None, false);
        }
    }
}

fn set_text(control: HWND, text: &str) {
    let wide: Vec<_> = text.encode_utf16().chain([0]).collect();
    unsafe {
        let _ = SetWindowTextW(control, PCWSTR(wide.as_ptr()));
    }
}

fn font(dpi: i32, size: i32, weight: FONT_WEIGHT) -> HFONT {
    unsafe {
        CreateFontW(
            -scaled(size, dpi),
            0,
            0,
            0,
            weight.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            DEFAULT_PITCH.0 as u32,
            w!("Segoe UI"),
        )
    }
}

fn format_time(ticks: i64) -> String {
    let seconds = ticks / TICKS_PER_SECOND;
    if seconds < 3600 {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    } else {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    }
}
