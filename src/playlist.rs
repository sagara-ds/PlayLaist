use std::{
    collections::{HashSet, VecDeque},
    fs, io,
    path::{Path, PathBuf, absolute},
};

const EXTENSIONS: &[&str] = &[
    "mp3", "wav", "m4a", "aac", "wma", "flac", "mp4", "m4v", "mov", "wmv", "avi", "mkv",
];

const HISTORY_LIMIT: usize = 512;

pub struct Playlist {
    files: Vec<PathBuf>,
    index: usize,
    shuffle: bool,
    upcoming: Vec<usize>,
    history: VecDeque<usize>,
    failed: HashSet<usize>,
}

impl Default for Playlist {
    fn default() -> Self {
        Self::new(Vec::new(), 0)
    }
}

impl Playlist {
    fn new(files: Vec<PathBuf>, index: usize) -> Self {
        let mut queue = Self {
            files,
            index,
            shuffle: true,
            upcoming: Vec::new(),
            history: VecDeque::new(),
            failed: HashSet::new(),
        };
        queue.start_round(true);
        queue
    }

    pub fn from_paths(paths: Vec<PathBuf>) -> io::Result<Self> {
        if let [path] = paths.as_slice() {
            let path = absolute(path)?;
            if path.is_dir() {
                return Ok(Self::new(folder_files(&path)?, 0));
            }
            if supported(&path) && path.is_file() {
                let mut files = path
                    .parent()
                    .and_then(|folder| folder_files(folder).ok())
                    .unwrap_or_default();
                if let Some(index) = files.iter().position(|file| file == &path) {
                    return Ok(Self::new(files, index));
                }
                let selected_name = file_name(&path).to_lowercase();
                if let Some(index) = files
                    .iter()
                    .position(|file| file_name(file).to_lowercase() == selected_name)
                {
                    return Ok(Self::new(files, index));
                }
                files.push(path.clone());
                sort_files(&mut files);
                let index = files.iter().position(|file| file == &path).unwrap_or(0);
                return Ok(Self::new(files, index));
            }
        }

        let mut files: Vec<_> = paths
            .into_iter()
            .map(absolute)
            .collect::<io::Result<Vec<_>>>()?
            .into_iter()
            .filter(|path| supported(path) && path.is_file())
            .collect();
        sort_files(&mut files);
        files.dedup();
        Ok(Self::new(files, 0))
    }

    pub fn files(&self) -> &[PathBuf] {
        &self.files
    }

    pub fn index(&self) -> usize {
        self.index
    }

    pub fn current(&self) -> Option<&Path> {
        self.files.get(self.index).map(PathBuf::as_path)
    }

    pub fn shuffle(&self) -> bool {
        self.shuffle
    }

    pub fn set_shuffle(&mut self, enabled: bool) {
        if self.shuffle != enabled {
            self.shuffle = enabled;
            self.history.clear();
            self.upcoming.clear();
            if enabled {
                self.start_round(true);
            }
        }
    }

    pub fn can_advance(&self) -> bool {
        self.files.len() - self.failed.len() > 1
    }

    pub fn can_go_back(&self) -> bool {
        if self.shuffle {
            self.history
                .iter()
                .any(|index| !self.failed.contains(index))
        } else {
            self.can_advance()
        }
    }

    pub fn advance(&mut self) -> bool {
        let next = if self.shuffle {
            if self.upcoming.is_empty() {
                self.start_round(false);
            }
            self.upcoming.pop()
        } else {
            self.in_order(true)
        };
        if let Some(index) = next {
            self.visit(index);
        }
        next.is_some()
    }

    pub fn previous(&mut self) -> bool {
        if !self.shuffle {
            return self.in_order(false).is_some_and(|index| {
                self.index = index;
                true
            });
        }
        while let Some(index) = self.history.pop_back() {
            if !self.failed.contains(&index) {
                self.upcoming
                    .retain(|entry| *entry != self.index && *entry != index);
                if !self.failed.contains(&self.index) {
                    self.upcoming.push(self.index);
                }
                self.index = index;
                return true;
            }
        }
        false
    }

    pub fn fail_current(&mut self) -> bool {
        if self.current().is_none() {
            return false;
        }
        self.failed.insert(self.index);
        self.upcoming.retain(|index| *index != self.index);
        self.advance()
    }

    pub fn select(&mut self, index: usize) -> bool {
        if index >= self.files.len() {
            return false;
        }
        self.failed.remove(&index);
        self.upcoming.retain(|entry| *entry != index);
        self.visit(index);
        true
    }

    fn visit(&mut self, index: usize) {
        if self.shuffle && index != self.index && !self.failed.contains(&self.index) {
            if self.history.len() == HISTORY_LIMIT {
                self.history.pop_front();
            }
            self.history.push_back(self.index);
        }
        self.index = index;
    }

    fn start_round(&mut self, current_already_played: bool) {
        self.upcoming.extend((0..self.files.len()).filter(|index| {
            !self.failed.contains(index) && (!current_already_played || *index != self.index)
        }));
        fastrand::shuffle(&mut self.upcoming);
        let length = self.upcoming.len();
        if length > 1 && self.upcoming.last() == Some(&self.index) {
            self.upcoming.swap(length - 1, 0);
        }
    }

    fn in_order(&self, forward: bool) -> Option<usize> {
        let length = self.files.len();
        (1..=length)
            .map(|step| {
                let offset = if forward { step } else { length - step };
                (self.index + offset) % length
            })
            .find(|index| !self.failed.contains(index))
    }
}

pub fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

pub fn file_patterns() -> String {
    EXTENSIONS
        .iter()
        .map(|ext| format!("*.{ext}"))
        .collect::<Vec<_>>()
        .join(";")
}

fn supported(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            EXTENSIONS
                .iter()
                .any(|candidate| extension.eq_ignore_ascii_case(candidate))
        })
}

fn folder_files(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mut files: Vec<_> = fs::read_dir(folder)?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| supported(path) && path.is_file())
        .collect();
    sort_files(&mut files);
    Ok(files)
}

fn sort_files(files: &mut [PathBuf]) {
    files.sort_by_cached_key(|path| (file_name(path).to_lowercase(), path.clone()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequential_playback_wraps_and_keeps_previous_working() {
        let mut queue = Playlist::new(vec!["01.mp3".into(), "02.mp4".into(), "03.wav".into()], 0);
        queue.set_shuffle(false);

        assert!(queue.advance());
        assert_eq!(queue.current(), Some(Path::new("02.mp4")));
        assert!(queue.advance());
        assert!(queue.advance());
        assert_eq!(queue.current(), Some(Path::new("01.mp3")));
        assert!(queue.previous());
        assert_eq!(queue.current(), Some(Path::new("03.wav")));
    }

    #[test]
    fn starts_at_the_file_that_was_opened() {
        let mut queue = Playlist::new(vec!["01.mp3".into(), "02.mp3".into(), "03.mp3".into()], 1);

        assert_eq!(queue.current(), Some(Path::new("02.mp3")));
        assert!(!queue.select(3));
    }

    #[test]
    fn shuffle_plays_each_item_once_per_round_without_immediate_repeats() {
        let mut queue = Playlist::new(vec!["a.mp3".into(), "b.mp3".into(), "c.mp3".into()], 1);
        assert!(queue.shuffle());
        let mut previous = None;
        for _ in 0..8 {
            let mut round = std::collections::HashSet::new();
            for _ in 0..3 {
                assert_ne!(Some(queue.index()), previous);
                assert!(round.insert(queue.index()));
                previous = Some(queue.index());
                assert!(queue.advance());
            }
        }
    }

    #[test]
    fn going_back_in_shuffle_returns_to_the_actual_previous_track() {
        let mut queue = Playlist::new(vec!["a.mp3".into(), "b.mp3".into(), "c.mp3".into()], 0);
        assert!(queue.advance());
        let second = queue.index();
        assert!(queue.previous());
        assert_eq!(queue.index(), 0);
        assert!(queue.advance());
        assert_eq!(queue.index(), second);
    }

    #[test]
    fn broken_files_are_skipped_and_an_all_broken_queue_stops() {
        let mut queue = Playlist::new(vec!["good.mp3".into(), "broken.mp3".into()], 1);
        assert!(queue.fail_current());
        for _ in 0..4 {
            assert_eq!(queue.index(), 0);
            assert!(queue.advance());
        }
        assert!(!queue.fail_current());
        assert!(!queue.advance());
        assert!(queue.select(0));
        assert!(queue.advance());
    }

    #[test]
    fn empty_queue_cannot_move_or_select_an_item() {
        let mut queue = Playlist::default();

        assert_eq!(queue.current(), None);
        assert!(!queue.advance());
        assert!(!queue.previous());
        assert!(!queue.select(0));
    }
}
