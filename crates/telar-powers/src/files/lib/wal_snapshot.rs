use super::{FilesError, WRITE_WAIT, open_guarded_ro_connection, sqlite_err};
use rusqlite::{Connection, MAIN_DB, OpenFlags};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

const WAL_HDR: usize = 32;
const FRAME_HDR: usize = 24;

#[derive(Clone, Copy)]
enum Endian {
    Little,
    Big,
}

type Checksum = (u32, u32);
type WalHeader = (Endian, usize, [u8; 8], Checksum);
type PendingPage<'a> = (usize, &'a [u8]);

pub(super) fn open_guarded_ro_snapshot_connection(target: &Path) -> Result<Connection, FilesError> {
    let wal_path = sidecar_path(target, "-wal");
    if is_absent_or_empty(&wal_path)? {
        if is_absent_or_empty(&sidecar_path(target, "-journal"))?
            && let Some(uri) = immutable_sqlite_uri(target)
        {
            let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_URI
                | OpenFlags::SQLITE_OPEN_NOFOLLOW;
            let conn = Connection::open_with_flags(uri, flags).map_err(|e| sqlite_err(&e))?;
            conn.busy_timeout(WRITE_WAIT).map_err(|e| sqlite_err(&e))?;
            return Ok(conn);
        }
        return open_guarded_ro_connection(target);
    }
    let mut last = None;
    for _ in 0..3 {
        let before = read_optional(&wal_path)?;
        let mut db = fs::read(target).map_err(|e| io_err(&e))?;
        let wal = read_optional(&wal_path)?.unwrap_or_default();
        if wal.is_empty() {
            return deserialize_snapshot(db);
        }
        if let Some(prev) = before.as_deref()
            && let Some(head) = prev.get(..WAL_HDR.min(prev.len()))
            && wal.starts_with(head)
        {
            apply_wal_frames(&mut db, &wal);
            return deserialize_snapshot(db);
        }
        last = Some((db, wal));
    }
    if sidecar_path(target, "-shm").exists() {
        return open_guarded_ro_connection(target);
    }
    let (mut db, wal) = last.unwrap_or_default();
    apply_wal_frames(&mut db, &wal);
    deserialize_snapshot(db)
}

fn deserialize_snapshot(mut db: Vec<u8>) -> Result<Connection, FilesError> {
    if db.starts_with(b"SQLite format 3\0")
        && let Some(ver) = db.get_mut(18..20)
        && ver == [2, 2]
    {
        ver.copy_from_slice(&[1, 1]);
    }
    let mut conn = Connection::open_in_memory().map_err(|e| sqlite_err(&e))?;
    if !db.is_empty() {
        conn.deserialize_read_exact(MAIN_DB, db.as_slice(), db.len(), true)
            .map_err(|e| sqlite_err(&e))?;
    }
    conn.busy_timeout(WRITE_WAIT).map_err(|e| sqlite_err(&e))?;
    Ok(conn)
}

fn apply_wal_frames(db: &mut Vec<u8>, wal: &[u8]) {
    let Some((endian, page_size, salt, mut cum)) = parse_wal_header(wal) else {
        return;
    };
    let (Some(frame_len), Some(mut rest)) = (FRAME_HDR.checked_add(page_size), wal.get(WAL_HDR..))
    else {
        return;
    };
    let mut pending: Vec<PendingPage<'_>> = Vec::new();
    while let Some((frame, next)) = rest.split_at_checked(frame_len) {
        rest = next;
        let Some((fhdr, page)) = frame.split_at_checked(FRAME_HDR) else {
            break;
        };
        let (Some(pgno), Some(db_size), Some(c0), Some(c1), Some(prefix)) = (
            read_word(fhdr, 0, Endian::Big).and_then(|v| usize::try_from(v).ok()),
            read_word(fhdr, 4, Endian::Big).and_then(|v| usize::try_from(v).ok()),
            read_word(fhdr, 16, Endian::Big),
            read_word(fhdr, 20, Endian::Big),
            fhdr.get(0..8),
        ) else {
            break;
        };
        if fhdr.get(8..16) != Some(salt.as_slice()) || pgno == 0 {
            break;
        }
        cum = wal_checksum(page, wal_checksum(prefix, cum, endian), endian);
        if cum != (c0, c1) {
            break;
        }
        pending.push((pgno, page));
        if db_size > 0 {
            commit_wal_pages(db, page_size, db_size, &mut pending);
        }
    }
}

fn commit_wal_pages(
    db: &mut Vec<u8>,
    page_size: usize,
    db_pages: usize,
    pending: &mut Vec<PendingPage<'_>>,
) {
    let Some(new_len) = db_pages.checked_mul(page_size) else {
        return pending.clear();
    };
    db.resize(new_len, 0);
    for (pgno, page) in pending.drain(..) {
        let slot = (pgno <= db_pages)
            .then(|| pgno.checked_sub(1)?.checked_mul(page_size))
            .flatten()
            .and_then(|s| db.get_mut(s..s.checked_add(page_size)?));
        if let Some(slot) = slot {
            slot.copy_from_slice(page);
        }
    }
}

fn parse_wal_header(wal: &[u8]) -> Option<WalHeader> {
    let hdr = wal.get(..WAL_HDR)?;
    let endian = match read_word(hdr, 0, Endian::Big)? {
        0x377f_0682 => Endian::Little,
        0x377f_0683 => Endian::Big,
        _ => return None,
    };
    let page_size = usize::try_from(read_word(hdr, 8, Endian::Big)?).ok()?;
    let valid = read_word(hdr, 4, Endian::Big)? == 3_007_000
        && (512..=65_536).contains(&page_size)
        && page_size.is_power_of_two();
    let salt: [u8; 8] = hdr.get(16..24)?.try_into().ok()?;
    let cksum = (
        read_word(hdr, 24, Endian::Big)?,
        read_word(hdr, 28, Endian::Big)?,
    );
    (valid && wal_checksum(hdr.get(0..24)?, (0, 0), endian) == cksum)
        .then_some((endian, page_size, salt, cksum))
}

fn wal_checksum(bytes: &[u8], (mut s0, mut s1): Checksum, endian: Endian) -> Checksum {
    for chunk in bytes.as_chunks::<8>().0 {
        let (Some(w0), Some(w1)) = (read_word(chunk, 0, endian), read_word(chunk, 4, endian))
        else {
            break;
        };
        s0 = s0.wrapping_add(w0).wrapping_add(s1);
        s1 = s1.wrapping_add(w1).wrapping_add(s0);
    }
    (s0, s1)
}

fn read_word(bytes: &[u8], offset: usize, endian: Endian) -> Option<u32> {
    let arr: [u8; 4] = bytes.get(offset..offset.checked_add(4)?)?.try_into().ok()?;
    Some(match endian {
        Endian::Big => u32::from_be_bytes(arr),
        Endian::Little => u32::from_le_bytes(arr),
    })
}

fn io_err(err: &io::Error) -> FilesError {
    FilesError::Io {
        message: err.to_string(),
    }
}

fn sidecar_path(target: &Path, suffix: &str) -> PathBuf {
    let mut name = target.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

fn is_absent_or_empty(path: &Path) -> Result<bool, FilesError> {
    match fs::symlink_metadata(path) {
        Ok(m) => Ok(m.len() == 0),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(true),
        Err(e) => Err(io_err(&e)),
    }
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, FilesError> {
    match fs::read(path) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_err(&e)),
    }
}

fn immutable_sqlite_uri(target: &Path) -> Option<String> {
    let raw = target.to_str()?;
    Some(format!(
        "file:{}?immutable=1",
        raw.replace('%', "%25")
            .replace('?', "%3F")
            .replace('#', "%23")
    ))
}
