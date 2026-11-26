use std::{
    io::Cursor,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};

use image::{ImageReader, Limits, imageops::FilterType};
use lofty::{
    config::ParseOptions, file::TaggedFileExt, picture::PictureType, probe::Probe, tag::Accessor,
};

pub const COVER_BACKDROP: [u8; 3] = [26, 36, 29];

pub struct Cover {
    pub width: i32,
    pub height: i32,
    pub bgra: Vec<u8>,
}

#[derive(Default)]
pub struct Metadata {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub cover: Option<Cover>,
}

pub struct MetadataReader {
    requests: mpsc::Sender<(usize, PathBuf)>,
    results: mpsc::Receiver<(usize, Metadata)>,
}

impl MetadataReader {
    pub fn new() -> Self {
        let (requests, incoming) = mpsc::channel::<(usize, PathBuf)>();
        let (completed, results) = mpsc::channel();
        let _ = thread::Builder::new()
            .name("album-art".into())
            .spawn(move || {
                while let Ok(request) = incoming.recv() {
                    let (generation, path) = incoming.try_iter().last().unwrap_or(request);
                    let metadata = read_metadata(&path).unwrap_or_default();
                    if completed.send((generation, metadata)).is_err() {
                        break;
                    }
                }
            });
        Self { requests, results }
    }

    pub fn read(&self, generation: usize, path: PathBuf) {
        let _ = self.requests.send((generation, path));
    }

    pub fn take(&self, generation: usize) -> Option<Metadata> {
        self.results
            .try_iter()
            .filter_map(|(id, metadata)| (id == generation).then_some(metadata))
            .last()
    }
}

fn read_metadata(path: &Path) -> Option<Metadata> {
    let tagged = Probe::open(path)
        .ok()?
        .guess_file_type()
        .ok()?
        .options(
            ParseOptions::new()
                .read_properties(false)
                .read_cover_art(true),
        )
        .read()
        .ok()?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;
    let pictures = tagged.tags().iter().flat_map(|tag| tag.pictures());
    let cover = pictures
        .clone()
        .filter(|picture| picture.pic_type() == PictureType::CoverFront)
        .chain(pictures.filter(|picture| picture.pic_type() != PictureType::CoverFront))
        .find_map(|picture| decode(picture.data()));
    let cleanup = |value: std::borrow::Cow<'_, str>| {
        let value = value.trim().replace(['\r', '\n', '\0'], " ");
        (!value.is_empty()).then_some(value)
    };
    Some(Metadata {
        title: tag.title().and_then(cleanup),
        artist: tag.artist().and_then(cleanup),
        album: tag.album().and_then(cleanup),
        cover,
    })
}

fn decode(bytes: &[u8]) -> Option<Cover> {
    if bytes.len() > 32 * 1024 * 1024 {
        return None;
    }
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    let image = if image.width().max(image.height()) > 960 {
        image.resize(960, 960, FilterType::Triangle)
    } else {
        image
    };
    let width = image.width() as i32;
    let height = image.height() as i32;
    let mut bgra = image.into_rgba8().into_raw();
    for pixel in bgra.chunks_exact_mut(4) {
        let alpha = u16::from(pixel[3]);
        for (channel, background) in pixel[..3].iter_mut().zip(COVER_BACKDROP) {
            *channel = ((u16::from(*channel) * alpha + u16::from(background) * (255 - alpha) + 127)
                / 255) as u8;
        }
        pixel.swap(0, 2);
        pixel[3] = 0;
    }
    Some(Cover {
        width,
        height,
        bgra,
    })
}
