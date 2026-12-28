//! Local playback queue and per-file positions. No background scan on open.
use std::{
    cmp::Ordering,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};
pub(crate) const VIDEO: &str = "webm mkv ivf mp4 m4v mov avi qt 3gp 3g2";
pub(crate) const AUDIO:&str="opus mp1 mp2 mp3 wav flac m4a m4b aac ogg oga aiff aif alac mka caf ac3 eac3 ec3 ac4 dts truehd thd wv tta au snd";
fn ext(p: &Path) -> &str {
    p.extension().and_then(|s| s.to_str()).unwrap_or("")
}
fn kind(p: &Path) -> Option<bool> {
    let x = ext(p);
    [VIDEO, AUDIO]
        .iter()
        .position(|group| {
            group
                .split_ascii_whitespace()
                .any(|t| t.eq_ignore_ascii_case(x))
        })
        .map(|i| i == 0)
}
fn playlist(p: &Path) -> bool {
    ["m3u", "m3u8"]
        .iter()
        .any(|e| ext(p).eq_ignore_ascii_case(e))
}
fn natural(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.as_bytes(), b.as_bytes());
    while !x.is_empty() && !y.is_empty() {
        let ord = if x[0].is_ascii_digit() && y[0].is_ascii_digit() {
            let m = x.iter().take_while(|c| c.is_ascii_digit()).count();
            let n = y.iter().take_while(|c| c.is_ascii_digit()).count();
            let digits = |s: &[u8]| s.iter().position(|&c| c != b'0').unwrap_or(s.len());
            let p = &x[digits(&x[..m])..m];
            let q = &y[digits(&y[..n])..n];
            x = &x[m..];
            y = &y[n..];
            p.len().cmp(&q.len()).then_with(|| p.cmp(q)).then(m.cmp(&n))
        } else {
            let o = x[0].cmp(&y[0]);
            x = &x[1..];
            y = &y[1..];
            o
        };
        if !ord.is_eq() {
            return ord;
        }
    }
    x.len().cmp(&y.len())
}
fn folder(dir: &Path, k: Option<bool>) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return vec![];
    };
    let mut files: Vec<_> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let class = kind(&p)?;
            (k.is_none_or(|t| t == class) && e.file_type().ok()?.is_file())
                .then(|| (e.file_name().to_string_lossy().to_lowercase(), p))
        })
        .collect();
    files.sort_unstable_by(|a, b| natural(&a.0, &b.0).then_with(|| a.1.cmp(&b.1)));
    files.into_iter().map(|(_, p)| p).collect()
}
fn local_entry(line: &str) -> bool {
    let mut s = line;
    if s.starts_with('#')
        || s.is_empty()
        || s.starts_with("//")
        || s.starts_with("\\\\")
        || s.contains('\0')
    {
        return false;
    }
    if cfg!(windows)
        && s.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && s.as_bytes().get(1) == Some(&b':')
        && s.as_bytes()
            .get(2)
            .is_some_and(|c| matches!(c, b'/' | b'\\'))
    {
        s = &s[2..]
    }
    !s.contains(':') && !s.starts_with("/\\") && !s.starts_with("\\/")
}
fn list(path: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    let text = crate::captions::read_text(path)?;
    let parent = path.parent().unwrap_or(Path::new("."));
    for line in text.trim_start_matches('\u{feff}').lines().map(str::trim) {
        if !local_entry(line) {
            continue;
        }
        let p = parent.join(line);
        if kind(&p).is_some() {
            out.push(p)
        }
    }
    Ok(())
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Move {
    Stop,
    End,
    Go(usize),
}
pub struct Queue {
    pub files: Vec<PathBuf>,
    pub at: usize,
    pub auto: bool,
    pub repeat: bool,
    pub volume: i32,
    pub previous: i32,
    pub full: bool,
    pub on_top: bool,
    lazy: bool,
}
impl Queue {
    pub fn load(input: Vec<PathBuf>) -> Option<Self> {
        let mut files = vec![];
        let mut explicit = input.len() > 1;
        for p in input {
            if playlist(&p) {
                explicit = true;
                list(&p, &mut files).ok()?;
            } else if p.is_dir() {
                explicit = true;
                files.extend(folder(&p, None))
            } else if !explicit || kind(&p).is_some() {
                files.push(p)
            }
        }
        let at = files.iter().position(|p| p.is_file())?;
        Some(Self {
            files,
            at,
            auto: explicit,
            repeat: false,
            volume: 100,
            previous: 100,
            full: false,
            on_top: false,
            lazy: !explicit,
        })
    }
    pub fn append(&mut self, path: &Path) -> Option<usize> {
        let first = self.files.len();
        if playlist(path) {
            list(path, &mut self.files).ok()?;
        } else if path.is_dir() {
            self.files.extend(folder(path, None));
        } else if kind(path).is_some() && path.is_file() {
            self.files.push(path.to_owned())
        }
        let at = (first..self.files.len()).find(|&i| self.files[i].is_file())?;
        self.lazy = false;
        self.auto = true;
        Some(at)
    }
    #[cfg(any(windows, test))]
    pub fn save_list(&self, path: &Path) -> io::Result<()> {
        use std::io::Write;
        let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "invalid M3U8 path");
        if !ext(path).eq_ignore_ascii_case("m3u8") {
            return Err(invalid());
        }
        let path = std::path::absolute(path)?;
        let dir = path.parent().ok_or_else(invalid)?;
        let mut text = String::from("#EXTM3U\n");
        for file in &self.files {
            let absolute = std::path::absolute(file)?;
            let entry = absolute.strip_prefix(dir).unwrap_or(&absolute);
            let name = entry.to_str().ok_or_else(invalid)?;
            let name = if name.starts_with('#') || name.trim_start() != name {
                format!("./{name}")
            } else {
                name.to_owned()
            };
            if !local_entry(&name) || name.contains(['\r', '\n']) || name.trim_end() != name {
                return Err(invalid());
            }
            text.push_str(&name);
            text.push('\n');
            if text.len() > 8 << 20 {
                return Err(io::Error::other("playlist too large"));
            }
        }
        let tmp = dir.join(format!(".wv-list-{}.tmp", std::process::id()));
        let mut file = fs::File::create_new(&tmp)?;
        let result = file
            .write_all(text.as_bytes())
            .and_then(|_| file.sync_all());
        drop(file);
        let result = result.and_then(|_| fs::rename(&tmp, path));
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }
    pub fn expand(&mut self) {
        if !self.lazy {
            return;
        }
        self.lazy = false;
        let file = &self.files[self.at];
        let Some(k) = kind(file) else { return };
        let dir = file
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let files = folder(dir, Some(k));
        let pos = files
            .iter()
            .position(|p| p.file_name() == file.file_name())
            .or_else(|| {
                files.iter().position(|p| {
                    p.file_name()
                        .zip(file.file_name())
                        .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
                })
            });
        if let Some(i) = pos {
            self.at = i;
            self.files = files;
        }
    }
    pub fn neighbor(&self, next: bool) -> Option<usize> {
        if next {
            (self.at + 1..self.files.len()).find(|&i| self.files[i].is_file())
        } else {
            (0..self.at).rev().find(|&i| self.files[i].is_file())
        }
    }
    pub fn advance(&mut self, how: Move) -> bool {
        let target = match how {
            Move::Go(i) => Some(i),
            Move::End if self.repeat => Some(self.at),
            Move::End if self.auto => {
                self.expand();
                self.neighbor(true)
            }
            _ => None,
        };
        if let Some(i) = target.filter(|&i| self.files.get(i).is_some_and(|p| p.is_file())) {
            self.at = i;
            true
        } else {
            false
        }
    }
}
pub const MAX_MARKS: usize = 32;
pub struct Positions {
    dir: PathBuf,
    id: String,
    pub marks: Vec<u64>,
    pub resume: Option<f64>,
    enabled: bool,
}
fn millis(t: f64) -> u64 {
    (t * 1000.).round() as u64
}
fn read_rows(path: &Path) -> String {
    let mut s = String::new();
    if fs::File::open(path)
        .and_then(|f| f.take(512 * 1024).read_to_string(&mut s))
        .is_err()
    {
        s.clear();
    }
    s
}
fn store(path: &Path, key: &str, values: &[u64]) -> io::Result<()> {
    // Serialize updates by independent player windows. Lock a companion
    // file since replacing the data file changes the underlying file handle.
    fs::create_dir_all(path.parent().unwrap())?;
    let guard = fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path.with_extension("lock"))?;
    guard.lock()?;
    if path.file_name().is_some_and(|s| s == "resume-v9")
        && read_rows(&path.with_file_name("remember")).trim() != "1"
    {
        return Ok(());
    }
    let mut entries = String::new();
    if !values.is_empty() {
        entries.push_str(key);
        for v in values {
            entries.push_str(&format!(" {v}"))
        }
        entries.push('\n');
    }
    let mut rows = String::new();
    match fs::File::open(path) {
        Ok(f) => {
            // Never overwrite a truncated or unreadable store.
            if f.metadata()?.len() > 512 * 1024 {
                return Err(io::Error::other("invalid profile size"));
            }
            f.take(512 * 1024).read_to_string(&mut rows)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    for line in rows
        .lines()
        .filter(|line| line.split_once(' ').is_some_and(|(id, _)| id != key))
        .take(511)
    {
        entries.push_str(line);
        entries.push('\n');
    }
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&tmp, entries)?;
    let r = fs::rename(&tmp, path);
    if r.is_err() {
        let _ = fs::remove_file(tmp);
    }
    r
}
impl Positions {
    pub fn open(path: &Path, total: f64) -> Self {
        #[cfg(test)]
        let dir = std::env::var_os("WV_TEST_PROFILE")
            .map(PathBuf::from)
            .unwrap_or_default();
        #[cfg(not(test))]
        let dir = crate::theme::profile();
        Self::load(path, total, dir)
    }
    fn load(path: &Path, total: f64, dir: PathBuf) -> Self {
        // A stable local identity, including file length and write time.
        // Neither the path nor the file name goes into the profile.
        let meta = path.metadata().ok();
        let time = meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |t| t.as_nanos());
        let p = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
        let name = p.to_string_lossy();
        #[cfg(windows)]
        let name = name.to_lowercase();
        let key = name
            .bytes()
            .chain(meta.map_or(0, |m| m.len()).to_le_bytes())
            .chain(time.to_le_bytes())
            .fold(0xcbf29ce484222325u64, |n, b| {
                (n ^ b as u64).wrapping_mul(0x100000001b3)
            });
        let id = format!("{key:016x}");
        let enabled = !dir.as_os_str().is_empty() && read_rows(&dir.join("remember")).trim() == "1";
        let read = |file: &str| -> Vec<u64> {
            if dir.as_os_str().is_empty() {
                return vec![];
            }
            read_rows(&dir.join(file))
                .lines()
                .find_map(|line| {
                    let (k, data) = line.split_once(' ')?;
                    (k == id).then(|| {
                        data.split_whitespace()
                            .filter_map(|s| s.parse::<u64>().ok())
                            .filter(|&v| v < millis(total))
                            .take(MAX_MARKS)
                            .collect()
                    })
                })
                .unwrap_or_default()
        };
        let mut marks = read("bookmarks-v9");
        marks.sort_unstable();
        marks.dedup();
        let resume = enabled
            .then(|| read("resume-v9").first().copied())
            .flatten()
            .map(|n| n as f64 / 1000.)
            .filter(|&t| total >= 60. && t >= 5. && t + 10. < total);
        Self {
            dir,
            id,
            marks,
            resume,
            enabled,
        }
    }
    pub fn save(&self, pos: f64, total: f64, done: bool) -> io::Result<()> {
        if !self.enabled || total < 60. || read_rows(&self.dir.join("remember")).trim() != "1" {
            return Ok(());
        }
        let value = [millis(pos)];
        let row = if done || pos < 5. || pos + 10. >= total {
            &[][..]
        } else {
            &value[..]
        };
        store(&self.dir.join("resume-v9"), &self.id, row)
    }
    pub fn toggle(&mut self, t: f64) -> io::Result<()> {
        let t = millis(t);
        let mut next = self.marks.clone();
        if let Some(i) = next.iter().position(|v| v.abs_diff(t) <= 800) {
            next.remove(i);
        } else if next.len() < MAX_MARKS {
            next.push(t);
            next.sort_unstable();
        } else {
            return Err(io::Error::other("32 bookmarks"));
        }
        if !self.dir.as_os_str().is_empty() {
            store(&self.dir.join("bookmarks-v9"), &self.id, &next)?
        }
        self.marks = next;
        Ok(())
    }
    pub fn jump(&self, t: f64, next: bool) -> Option<f64> {
        let ms = millis(t);
        (if next {
            self.marks.iter().find(|&&v| v > ms.saturating_add(800))
        } else {
            self.marks
                .iter()
                .rev()
                .find(|&&v| v.saturating_add(800) < ms)
        })
        .map(|&v| v as f64 / 1000.)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(s: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "wv9-{}-{s}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&p).unwrap();
        p
    }
    #[test]
    fn local_queue_skips_missing_and_network() {
        let p = fixture("queue");
        for f in ["Кино 10.mp4", "Кино 2.mp4", "music.wav"] {
            fs::write(p.join(f), []).unwrap()
        }
        let mut q = Queue::load(vec![p.join("Кино 2.mp4")]).unwrap();
        assert!(q.neighbor(true).is_none());
        q.expand();
        assert_eq!(q.at, 0);
        assert_eq!(q.files.len(), 2);
        assert!(!q.advance(Move::End));
        q.auto = true;
        assert!(q.advance(Move::End));
        assert_eq!(q.at, 1);
        assert!(!q.advance(Move::End));
        q.repeat = true;
        assert!(q.advance(Move::End));
        assert!(!q.advance(Move::Stop));
        let file = p.join("индекс.m3u8");
        fs::write(&file,"\u{feff}#EXTM3U\r\nhttps://example.org/net.mp4\n\\\\server\\share\\v.mp4\nКино 10.mp4\nmissing.mp4\nmusic.wav\n").unwrap();
        let mut q = Queue::load(vec![file]).unwrap();
        assert_eq!(q.files.len(), 3);
        assert!(q.auto);
        assert!(q.advance(Move::End));
        assert_eq!(q.at, 2);
        fs::remove_dir_all(p).unwrap()
    }
    #[test]
    fn local_playlist_roundtrip_and_extension_guard() {
        let dir = fixture("roundtrip");
        let a = dir.join("#1. Фильм.mkv");
        let b = dir.join("music.au");
        fs::write(&a, b"movie").unwrap();
        fs::write(&b, []).unwrap();
        let q = Queue::load(vec![a.clone(), b.clone(), a.clone()]).unwrap();
        let out = dir.join("мой список.m3u8");
        q.save_list(&out).unwrap();
        let r = Queue::load(vec![out.clone()]).unwrap();
        assert_eq!(r.files.len(), 3);
        assert_eq!(
            r.files[0].canonicalize().unwrap(),
            a.canonicalize().unwrap()
        );
        assert_eq!(r.files[1], b);
        assert_eq!(r.files[2], r.files[0]);
        assert!(q.save_list(&a).is_err());
        assert_eq!(fs::read(&a).unwrap(), b"movie");
        assert!(!fs::read_to_string(out)
            .unwrap()
            .contains(dir.to_str().unwrap()));
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn concurrent_updates_preserve_other_files() {
        let p = fixture("concurrent");
        let f = p.join("bookmarks-v9");
        std::thread::scope(|scope| {
            for i in 0..12 {
                let f = &f;
                scope.spawn(move || store(f, &format!("{i:016x}"), &[i]).unwrap());
            }
        });
        assert_eq!(read_rows(&f).lines().count(), 12);
        fs::remove_dir_all(p).unwrap();
    }
    #[test]
    fn resume_and_explicit_bookmarks() {
        let p = fixture("positions");
        let f = p.join("video.mp4");
        fs::write(&f, "a").unwrap();
        let mut m = Positions::load(&f, 180., p.clone());
        m.toggle(22.).unwrap();
        m.toggle(3.).unwrap();
        m.save(30., 180., false).unwrap();
        assert!(!p.join("resume-v9").exists());
        assert_eq!(m.jump(22., false), Some(3.));
        fs::write(p.join("remember"), "1").unwrap();
        let m = Positions::load(&f, 180., p.clone());
        assert_eq!(m.marks, [3000, 22000]);
        m.save(40., 180., false).unwrap();
        let mut m = Positions::load(&f, 180., p.clone());
        assert_eq!(m.resume, Some(40.));
        m.toggle(22.4).unwrap();
        m.save(179., 180., false).unwrap();
        let m = Positions::load(&f, 180., p.clone());
        assert_eq!(m.resume, None);
        assert_eq!(m.marks, [3000]);
        fs::write(&f, "longer").unwrap();
        assert!(Positions::load(&f, 180., p.clone()).marks.is_empty());
        fs::remove_dir_all(p).unwrap()
    }
}
