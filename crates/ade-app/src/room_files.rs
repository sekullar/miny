//! A room on disk: `<id>.json` holds the room, `<id>.meta.json` its name and where its agents work.
//!
//! Writing happens on a thread of the open room, so a slow disk does not hold up the window. An
//! open room is locked: two running copies of Miny would overwrite each other's changes.
#![allow(dead_code)] // wired up with the room screen

use std::{
    fs::{self, File, TryLockError},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{RecvTimeoutError, Sender, channel},
    },
    thread::JoinHandle,
    time::Duration,
};

use ade_remote::json::{self, Value};
use ade_room::{MAX_ROOM_BYTES, Room, SeatId};

const MAX_META_BYTES: usize = 64 * 1024;
const RETRY_AFTER: Duration = Duration::from_secs(10);

/// What the room itself does not know.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Meta {
    pub name: String,
    /// What the user is called in this room; offered for the next one.
    pub my_name: String,
    pub saved_ms: u64,
    pub seats: Vec<SeatMeta>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeatMeta {
    pub seat: SeatId,
    pub folder: PathBuf,
    /// The agent's own conversation id, to go on where it stopped.
    pub resume: Option<String>,
}

/// A saved room in the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedRoom {
    pub id: String,
    pub name: String,
    pub my_name: String,
    pub agents: usize,
    pub saved_ms: u64,
}

/// The room and its [`Meta`], ready to be written.
type Job = (String, String);

/// The files of one open room.
pub struct RoomFiles {
    id: String,
    _lock: File,
    jobs: Option<Sender<Job>>,
    writer: Option<JoinHandle<()>>,
    failing: Arc<AtomicBool>,
}

pub fn default_dir() -> Option<PathBuf> {
    ade_state::default_state_path().parent().map(|dir| dir.join("rooms"))
}

/// Saved rooms, the last used one first.
pub fn list(dir: &Path) -> Vec<SavedRoom> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    let mut rooms: Vec<SavedRoom> = entries
        .filter_map(|entry| {
            let name = entry.file_name();
            let id = name.to_str()?.strip_suffix(".json").filter(|id| valid_id(id))?;
            let meta = read_meta(dir, id);
            let name = if meta.name.is_empty() { "Adsız oda".to_owned() } else { meta.name };
            Some(SavedRoom {
                id: id.to_owned(),
                name,
                my_name: meta.my_name,
                agents: meta.seats.len(),
                saved_ms: meta.saved_ms,
            })
        })
        .collect();
    rooms.sort_by(|a, b| b.saved_ms.cmp(&a.saved_ms).then_with(|| a.id.cmp(&b.id)));
    rooms
}

fn valid_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn read_meta(dir: &Path, id: &str) -> Meta {
    read_bounded(&dir.join(format!("{id}.meta.json")), MAX_META_BYTES)
        .ok()
        .and_then(|text| decode_meta(&text))
        .unwrap_or_default()
}

fn read_bounded(path: &Path, max: usize) -> io::Result<String> {
    if fs::metadata(path)?.len() > max as u64 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    fs::read_to_string(path)
}

impl RoomFiles {
    /// Reserves a new room. Nothing is written before the first [`RoomFiles::save`].
    pub fn create(dir: &Path) -> Result<RoomFiles, String> {
        let bytes: [u8; 8] = ade_remote::crypto::random_array()
            .map_err(|_| "Bu bilgisayarda oda numarası üretilemedi.".to_owned())?;
        fs::create_dir_all(dir).map_err(|e| format!("Oda klasörü açılamadı: {e}"))?;
        Self::lock(dir, ade_remote::crypto::to_hex(&bytes))
    }

    /// Opens a saved room. On an error its files stay as they are.
    pub fn open(dir: &Path, id: &str) -> Result<(RoomFiles, Room, Meta), String> {
        if !valid_id(id) {
            return Err("Böyle bir oda yok.".to_owned());
        }
        let path = dir.join(format!("{id}.json"));
        if !path.is_file() {
            return Err("Oda dosyası bulunamadı.".to_owned());
        }
        let files = Self::lock(dir, id.to_owned())?;
        let room = read_bounded(&path, MAX_ROOM_BYTES)
            .map_err(|e| e.to_string())
            .and_then(|text| Room::from_json(&text).map_err(|e| e.to_string()))
            .map_err(|e| format!("Oda dosyası okunamadı, dosyaya dokunulmadı: {} ({e})", path.display()))?;
        Ok((files, room, read_meta(dir, id)))
    }

    fn lock(dir: &Path, id: String) -> Result<RoomFiles, String> {
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join(format!("{id}.lock")))
            .map_err(|e| format!("Oda kilidi açılamadı: {e}"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err("Bu oda şu anda başka bir Miny penceresinde açık.".to_owned());
            }
            Err(TryLockError::Error(e)) => return Err(format!("Oda kilitlenemedi: {e}")),
        }
        let failing = Arc::new(AtomicBool::new(false));
        let (jobs, writer) = start_writer(dir, &id, failing.clone())
            .map_err(|e| format!("Oda kaydı başlatılamadı: {e}"))?;
        Ok(RoomFiles { id, _lock: lock, jobs: Some(jobs), writer: Some(writer), failing })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn save(&self, room: &Room, meta: &Meta) {
        if let Some(jobs) = &self.jobs {
            let _ = jobs.send((room.to_json(), encode_meta(meta)));
        }
    }

    /// Whether the last write failed. It is tried again.
    pub fn failing(&self) -> bool {
        self.failing.load(Ordering::Relaxed)
    }
}

impl Drop for RoomFiles {
    fn drop(&mut self) {
        self.jobs = None;
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

fn start_writer(
    dir: &Path,
    id: &str,
    failing: Arc<AtomicBool>,
) -> io::Result<(Sender<Job>, JoinHandle<()>)> {
    let (jobs, inbox) = channel::<Job>();
    let room_path = dir.join(format!("{id}.json"));
    let meta_path = dir.join(format!("{id}.meta.json"));
    let writer = std::thread::Builder::new().name("room-save".into()).spawn(move || {
        let mut unsaved: Option<Job> = None;
        loop {
            let next = if unsaved.is_some() {
                inbox.recv_timeout(RETRY_AFTER)
            } else {
                inbox.recv().map_err(|_| RecvTimeoutError::Disconnected)
            };
            let closing = matches!(next, Err(RecvTimeoutError::Disconnected));
            if let Ok(job) = next {
                // Only the newest state matters.
                unsaved = Some(inbox.try_iter().last().unwrap_or(job));
            }
            if let Some((room, meta)) = &unsaved {
                let saved = ade_state::write_atomic(&room_path, room.as_bytes())
                    .and_then(|()| ade_state::write_atomic(&meta_path, meta.as_bytes()));
                failing.store(saved.is_err(), Ordering::Relaxed);
                if saved.is_ok() {
                    unsaved = None;
                }
            }
            if closing {
                return;
            }
        }
    })?;
    Ok((jobs, writer))
}

fn encode_meta(meta: &Meta) -> String {
    let seats = meta.seats.iter().map(|s| {
        let mut fields = vec![
            ("seat", Value::uint(u64::from(s.seat.0))),
            ("folder", Value::str(s.folder.to_string_lossy())),
        ];
        if let Some(resume) = &s.resume {
            fields.push(("resume", Value::str(resume)));
        }
        Value::object(fields)
    });
    json::to_string(&Value::object(vec![
        ("v", Value::uint(1)),
        ("name", Value::str(&meta.name)),
        ("me", Value::str(&meta.my_name)),
        ("saved", Value::uint(meta.saved_ms)),
        ("seats", Value::Array(seats.collect())),
    ]))
}

fn decode_meta(text: &str) -> Option<Meta> {
    let root = json::parse(text, MAX_META_BYTES).ok()?;
    if root.get("v").and_then(Value::as_u64) != Some(1) {
        return None;
    }
    let Some(Value::Array(seats)) = root.get("seats") else {
        return None;
    };
    Some(Meta {
        name: root.get("name")?.as_str()?.to_owned(),
        my_name: root.get("me").and_then(Value::as_str).unwrap_or_default().to_owned(),
        saved_ms: root.get("saved").and_then(Value::as_u64).unwrap_or(0),
        seats: seats
            .iter()
            .filter_map(|s| {
                Some(SeatMeta {
                    seat: SeatId(u32::try_from(s.get("seat")?.as_u64()?).ok()?),
                    folder: PathBuf::from(s.get("folder")?.as_str()?),
                    resume: s.get("resume").and_then(Value::as_str).map(str::to_owned),
                })
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::room_host::tests::temp_dir;

    fn meta(name: &str, saved_ms: u64) -> Meta {
        let seats = vec![
            SeatMeta { seat: SeatId(2), folder: r"C:\İş Dosyaları\oda".into(), resume: Some("a-1".into()) },
            SeatMeta { seat: SeatId(3), folder: "b".into(), resume: None },
        ];
        Meta { name: name.into(), my_name: "Efe".into(), saved_ms, seats }
    }

    #[test]
    fn a_room_comes_back_with_its_name_and_folders() {
        let dir = temp_dir("files");
        assert!(list(&dir).is_empty());
        let (room, _) = Room::new("Sen");
        let first = RoomFiles::create(&dir).unwrap();
        // Many changes while the first one is being written: the last one counts.
        for i in 0..50 {
            first.save(&room, &meta("eski ad", i));
        }
        first.save(&room, &meta("Miny \"oda\"", 10));
        let id = first.id().to_owned();
        drop(first);
        let second = RoomFiles::create(&dir).unwrap();
        second.save(&room, &meta("yeni", 20));
        drop(second);
        fs::write(dir.join("baska.json"), "{}").unwrap();

        let rooms = list(&dir);
        assert_eq!(rooms.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["yeni", "Miny \"oda\""]);
        let (_files, reopened, read) = RoomFiles::open(&dir, &id).unwrap();
        assert_eq!(read, meta("Miny \"oda\"", 10));
        assert_eq!(reopened.seats().len(), 1);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn an_open_room_cannot_be_opened_twice() {
        let dir = temp_dir("lock");
        let files = RoomFiles::create(&dir).unwrap();
        files.save(&Room::new("Sen").0, &Meta::default());
        let id = files.id().to_owned();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !dir.join(format!("{id}.json")).is_file() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(RoomFiles::open(&dir, &id).err().unwrap().contains("başka bir Miny"));
        drop(files);
        assert!(RoomFiles::open(&dir, &id).is_ok());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_damaged_room_file_is_kept_and_reported() {
        let dir = temp_dir("damaged");
        let id = "0123456789abcdef";
        let path = dir.join(format!("{id}.json"));
        fs::write(&path, "{\"v\":1, bozuk").unwrap();
        let error = RoomFiles::open(&dir, id).err().unwrap();
        assert!(error.contains(id), "{error}");
        assert_eq!(fs::read_to_string(&path).unwrap(), "{\"v\":1, bozuk");
        assert_eq!(list(&dir)[0].name, "Adsız oda");
        for bad in ["..\\0123456789abc", "0123456789ABCDEF", "", "fedcba9876543210"] {
            assert!(RoomFiles::open(&dir, bad).is_err());
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_failed_write_is_reported() {
        let dir = temp_dir("full");
        let files = RoomFiles::create(&dir).unwrap();
        // A folder in the way of the file.
        fs::create_dir_all(dir.join(format!("{}.json", files.id())).join("x")).unwrap();
        files.save(&Room::new("Sen").0, &Meta::default());
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !files.failing() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(files.failing());
        drop(files);
        let _ = fs::remove_dir_all(dir);
    }
}
