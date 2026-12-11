//! Out-of-band clipboard blob store (`/api/v1/clipboard/blob`), host-to-client
//! clipboard file-offer registry (`/api/v1/file-transfer/{id}/{index}`), and
//! client-to-host on-demand chunk staging (`/api/v1/file-transfer/chunk/{ticket}`).
//!
//! Security boundaries:
//! - Every blob, offer, and chunk ticket is strictly scoped to the paired device's UUID.
//! - Host directory walks skip symlinks, junctions, and NTFS reparse points, and enforce
//!   count, depth, and total-byte caps (`MAX_CLIPBOARD_FILES`, `MAX_CLIPBOARD_FILE_TOTAL_BYTES`).
//! - Incoming client file offers are validated against path traversal, reserved names,
//!   and size limits, written into a private per-session temp directory, and removed
//!   automatically when replaced or when the stream ends (`StagingGuard`).

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail};
use rubylight_protocol::clipboard_sync::{
    BlobRef, FileOffer, FileOfferEntry, MAX_BLOB_BYTES, MAX_CLIPBOARD_FILE_TOTAL_BYTES,
    MAX_CLIPBOARD_FILES, MAX_FILE_CHUNK_BYTES, is_hex_id, validate_relative_path,
};

/// Maximum cached out-of-band blobs per paired device.
const MAX_BLOBS_PER_DEVICE: usize = 8;
/// Maximum total bytes held in the in-memory blob store across all devices (128 MiB).
const MAX_TOTAL_BLOB_BYTES: usize = 128 * 1024 * 1024;
/// Lifetime of an out-of-band clipboard blob.
const BLOB_TTL: Duration = Duration::from_secs(300);
/// Maximum active host file offers per paired device.
const MAX_OFFERS_PER_DEVICE: usize = 8;
/// Lifetime of a clipboard file offer (1 hour).
const OFFER_TTL: Duration = Duration::from_secs(3600);
/// Lifetime of an in-flight chunk pull ticket.
const TICKET_TTL: Duration = Duration::from_secs(90);

pub static CLIPBOARD_BLOBS: LazyLock<ClipboardBlobs> = LazyLock::new(ClipboardBlobs::new);

fn random_hex_64() -> String {
    let bytes: [u8; 32] = rand::random();
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

#[derive(Clone)]
struct StoredBlob {
    id: String,
    device: String,
    mime: String,
    data: Vec<u8>,
    created_at: Instant,
}

struct StoredHostOffer {
    device: String,
    offer: FileOffer,
    /// Absolute local path for each entry in `offer.files` (`None` for directories).
    paths: Vec<Option<PathBuf>>,
    created_at: Instant,
}

struct PendingTicket {
    device: String,
    expected_len: usize,
    created_at: Instant,
    tx: mpsc::SyncSender<Result<Vec<u8>, String>>,
}

#[derive(Default)]
struct StoreInner {
    blobs: VecDeque<StoredBlob>,
    total_blob_bytes: usize,
    offers: BTreeMap<String, StoredHostOffer>,
    tickets: BTreeMap<String, PendingTicket>,
}

/// Process-wide store backing out-of-band PNG/offer blobs and clipboard file transfers.
#[derive(Default)]
pub struct ClipboardBlobs {
    inner: Mutex<StoreInner>,
}

impl ClipboardBlobs {
    pub fn new() -> Self {
        Self::default()
    }

    fn prune_locked(inner: &mut StoreInner, now: Instant) {
        while let Some(front) = inner.blobs.front() {
            if now.saturating_duration_since(front.created_at) >= BLOB_TTL {
                if let Some(removed) = inner.blobs.pop_front() {
                    inner.total_blob_bytes =
                        inner.total_blob_bytes.saturating_sub(removed.data.len());
                }
            } else {
                break;
            }
        }
        if inner.blobs.is_empty() && inner.blobs.capacity() > 0 {
            inner.blobs.shrink_to_fit();
        }
        inner
            .offers
            .retain(|_, o| now.saturating_duration_since(o.created_at) < OFFER_TTL);
        inner
            .tickets
            .retain(|_, t| now.saturating_duration_since(t.created_at) < TICKET_TTL);
    }

    /// Stores a blob owned by `device` and returns its wire [`BlobRef`].
    pub fn insert_blob(
        &self,
        device: &str,
        mime: &str,
        data: Vec<u8>,
        max_bytes: usize,
    ) -> Result<BlobRef> {
        let cap = max_bytes.min(MAX_BLOB_BYTES);
        if data.is_empty() || data.len() > cap {
            bail!("clipboard blob size {} outside 1..={cap}", data.len());
        }
        let now = Instant::now();
        let mut inner = self.inner.lock().unwrap();
        Self::prune_locked(&mut inner, now);

        // Enforce per-device count cap.
        let mut dev_count = inner.blobs.iter().filter(|b| b.device == device).count();
        while dev_count >= MAX_BLOBS_PER_DEVICE {
            if let Some(pos) = inner.blobs.iter().position(|b| b.device == device)
                && let Some(removed) = inner.blobs.remove(pos)
            {
                inner.total_blob_bytes = inner.total_blob_bytes.saturating_sub(removed.data.len());
                dev_count -= 1;
            } else {
                break;
            }
        }
        // Enforce global memory cap.
        while inner.total_blob_bytes + data.len() > MAX_TOTAL_BLOB_BYTES {
            if let Some(removed) = inner.blobs.pop_front() {
                inner.total_blob_bytes = inner.total_blob_bytes.saturating_sub(removed.data.len());
            } else {
                break;
            }
        }

        let id = random_hex_64();
        let size = data.len() as u64;
        inner.total_blob_bytes += data.len();
        inner.blobs.push_back(StoredBlob {
            id: id.clone(),
            device: device.to_owned(),
            mime: mime.to_owned(),
            data,
            created_at: now,
        });
        Ok(BlobRef {
            id,
            mime: mime.to_owned(),
            size,
        })
    }

    /// Reads a blob by `id` if it belongs to `device` and has not expired.
    pub fn get_blob(&self, device: &str, id: &str) -> Option<(String, Vec<u8>)> {
        if !is_hex_id(id, 1, 128) {
            return None;
        }
        let now = Instant::now();
        let mut inner = self.inner.lock().unwrap();
        Self::prune_locked(&mut inner, now);
        inner
            .blobs
            .iter()
            .find(|b| b.id == id && b.device == device)
            .map(|b| (b.mime.clone(), b.data.clone()))
    }

    /// Collects and validates a host file offer from `roots` without storing it yet so callers
    /// can check echo-suppression caches before mutating `CLIPBOARD_BLOBS`.
    pub fn collect_host_offer(
        &self,
        roots: &[PathBuf],
    ) -> Result<(FileOffer, Vec<Option<PathBuf>>)> {
        let (entries, paths, total_size) = collect_safe_entries(roots)?;
        let id = random_hex_64();
        let offer = FileOffer {
            version: FileOffer::VERSION,
            id,
            source: "clipboard".into(),
            total_size,
            expires_in: OFFER_TTL.as_secs() as u32,
            files: entries,
        };
        if !offer.validate() {
            bail!("generated clipboard file offer failed validation");
        }
        Ok((offer, paths))
    }

    /// Registers an already-collected host file offer for `device`.
    pub fn store_host_offer(&self, device: &str, offer: &FileOffer, paths: Vec<Option<PathBuf>>) {
        let now = Instant::now();
        let mut inner = self.inner.lock().unwrap();
        Self::prune_locked(&mut inner, now);

        // Evict oldest offer for this device if over cap.
        while inner.offers.values().filter(|o| o.device == device).count() >= MAX_OFFERS_PER_DEVICE
        {
            let oldest = inner
                .offers
                .iter()
                .filter(|(_, o)| o.device == device)
                .min_by_key(|(_, o)| o.created_at)
                .map(|(k, _)| k.clone());
            if let Some(key) = oldest {
                inner.offers.remove(&key);
            } else {
                break;
            }
        }
        inner.offers.insert(
            offer.id.clone(),
            StoredHostOffer {
                device: device.to_owned(),
                offer: offer.clone(),
                paths,
                created_at: now,
            },
        );
    }

    /// Walks local host `roots` (from `CF_HDROP`) safely, registers a bounded offer for
    /// `device`, and returns the wire [`FileOffer`].
    pub fn register_host_offer(&self, device: &str, roots: &[PathBuf]) -> Result<FileOffer> {
        let (offer, paths) = self.collect_host_offer(roots)?;
        self.store_host_offer(device, &offer, paths);
        Ok(offer)
    }

    /// Looks up a host-offered file for `device` by `offer_id` and `index`.
    pub fn host_offer_file(
        &self,
        device: &str,
        offer_id: &str,
        index: usize,
    ) -> Option<(PathBuf, u64)> {
        if !is_hex_id(offer_id, 16, 128) {
            return None;
        }
        let now = Instant::now();
        let mut inner = self.inner.lock().unwrap();
        Self::prune_locked(&mut inner, now);
        let stored = inner.offers.get(offer_id)?;
        if stored.device != device {
            return None;
        }
        let entry = stored.offer.files.get(index)?;
        if entry.dir {
            return None;
        }
        let path = stored.paths.get(index)?.as_ref()?.clone();
        Some((path, entry.size))
    }

    /// Registers a one-shot chunk pull ticket for a client-to-host file transfer.
    pub fn register_chunk_ticket(
        &self,
        device: &str,
        expected_len: usize,
    ) -> (String, mpsc::Receiver<Result<Vec<u8>, String>>) {
        let ticket = random_hex_64();
        let (tx, rx) = mpsc::sync_channel(1);
        let now = Instant::now();
        let mut inner = self.inner.lock().unwrap();
        Self::prune_locked(&mut inner, now);
        inner.tickets.insert(
            ticket.clone(),
            PendingTicket {
                device: device.to_owned(),
                expected_len: expected_len.min(MAX_FILE_CHUNK_BYTES),
                created_at: now,
                tx,
            },
        );
        (ticket, rx)
    }

    /// Completes a pending chunk pull ticket uploaded by `device`.
    pub fn complete_chunk_ticket(
        &self,
        device: &str,
        ticket: &str,
        result: Result<Vec<u8>, String>,
    ) -> Result<(), &'static str> {
        if !is_hex_id(ticket, 16, 128) {
            return Err("invalid_ticket");
        }
        let now = Instant::now();
        let mut inner = self.inner.lock().unwrap();
        Self::prune_locked(&mut inner, now);
        let Some(entry) = inner.tickets.remove(ticket) else {
            return Err("not_found");
        };
        if entry.device != device {
            // Put back only if not expired, or fail closed.
            return Err("forbidden");
        }
        let checked = match result {
            Ok(bytes) if bytes.len() > entry.expected_len => {
                let _ = entry.tx.try_send(Err("chunk_too_large".into()));
                return Err("too_large");
            }
            other => other,
        };
        let _ = entry.tx.try_send(checked);
        Ok(())
    }

    /// Cancels any pending chunk pull tickets for `device` immediately so disconnecting
    /// or closing a stream wakes `materialize_client_offer` without waiting for timeout.
    pub fn cancel_device_tickets(&self, device: &str) {
        let mut inner = self.inner.lock().unwrap();
        let doomed: Vec<String> = inner
            .tickets
            .iter()
            .filter(|(_, t)| t.device == device)
            .map(|(k, _)| k.clone())
            .collect();
        for key in doomed {
            if let Some(entry) = inner.tickets.remove(&key) {
                let _ = entry.tx.try_send(Err("session closed".into()));
            }
        }
    }

    /// Releases in-memory PNG/clipboard blobs and cancels pending chunk tickets for `device`
    /// when its last active stream ends, while keeping non-expired host file-offer metadata
    /// intact across quick reconnects. Also prunes expired entries across all devices and
    /// shrinks the queue when empty so idle host RAM stays minimal.
    pub fn release_device_blobs(&self, device: &str) {
        let now = Instant::now();
        let mut inner = self.inner.lock().unwrap();
        Self::prune_locked(&mut inner, now);
        let mut retained = VecDeque::new();
        let mut total = 0usize;
        for blob in inner.blobs.drain(..) {
            if blob.device != device {
                total += blob.data.len();
                retained.push_back(blob);
            }
        }
        inner.blobs = retained;
        inner.total_blob_bytes = total;
        let doomed: Vec<String> = inner
            .tickets
            .iter()
            .filter(|(_, t)| t.device == device)
            .map(|(k, _)| k.clone())
            .collect();
        for key in doomed {
            if let Some(entry) = inner.tickets.remove(&key) {
                let _ = entry.tx.try_send(Err("session closed".into()));
            }
        }
    }

    /// Drops all blobs, offers, and pending chunk tickets belonging to `device`.
    pub fn release_device(&self, device: &str) {
        let mut inner = self.inner.lock().unwrap();
        let mut retained = VecDeque::new();
        let mut total = 0usize;
        for blob in inner.blobs.drain(..) {
            if blob.device != device {
                total += blob.data.len();
                retained.push_back(blob);
            }
        }
        inner.blobs = retained;
        inner.total_blob_bytes = total;
        inner.offers.retain(|_, o| o.device != device);
        let doomed: Vec<String> = inner
            .tickets
            .iter()
            .filter(|(_, t)| t.device == device)
            .map(|(k, _)| k.clone())
            .collect();
        for key in doomed {
            if let Some(entry) = inner.tickets.remove(&key) {
                let _ = entry.tx.try_send(Err("device released".into()));
            }
        }
    }

    /// Drops all blobs, offers, and tickets across all devices.
    pub fn release_all(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.blobs.clear();
        inner.blobs.shrink_to_fit();
        inner.total_blob_bytes = 0;
        inner.offers.clear();
        for (_, entry) in std::mem::take(&mut inner.tickets) {
            let _ = entry.tx.try_send(Err("host stopping".into()));
        }
    }
}

/// RAII temp-staging directory for client-copied files materialized on the host.
/// Dropping the guard removes every staged file and subdirectory cleanly.
pub struct StagingGuard {
    dir: PathBuf,
}

/// How long a staging leaf may sit before a later guard creation sweeps it, when
/// no live guard holds it (a leaf whose guard was dropped with the process).
const STALE_STAGING_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// Staging leaves held by a live guard in this process: a sweep never touches one,
/// however old the clipboard files in it still are.
static LIVE_STAGING: LazyLock<Mutex<std::collections::HashSet<PathBuf>>> =
    LazyLock::new(|| Mutex::new(std::collections::HashSet::new()));

fn staging_is_live(dir: &Path) -> bool {
    LIVE_STAGING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains(dir)
}

fn staging_is_stale(meta: &fs::Metadata, now: SystemTime) -> bool {
    meta.modified()
        .ok()
        .and_then(|modified| now.duration_since(modified).ok())
        .is_some_and(|age| age > STALE_STAGING_AGE)
}

/// Sweeps stale leaves under other sessions' staging directories (never the
/// session about to stage, never a live guard's leaf, never a link), and any
/// stale session directory left empty. A fresh empty session directory is
/// left alone: a concurrent creation may have ensured it but not yet placed
/// its leaf, and removing it would fail that leaf's creation with NotFound.
/// A live session's directory is never removed from under it: `remove_dir`
/// fails while its leaves are there.
fn sweep_stale_staging_at(root: &Path, keep_session_dir: &Path, now: SystemTime) {
    let Ok(sessions) = fs::read_dir(root) else {
        return;
    };
    for session in sessions.flatten() {
        let session_path = session.path();
        if session_path == keep_session_dir {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&session_path) else {
            continue;
        };
        if is_reparse_or_symlink(&meta) || !meta.is_dir() {
            continue;
        }
        let session_stale = staging_is_stale(&meta, now);
        if let Ok(leaves) = fs::read_dir(&session_path) {
            for leaf in leaves.flatten() {
                let path = leaf.path();
                if staging_is_live(&path) {
                    continue;
                }
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if is_reparse_or_symlink(&meta) || !meta.is_dir() {
                    continue;
                }
                if staging_is_stale(&meta, now) {
                    let _ = fs::remove_dir_all(&path);
                }
            }
        }
        if session_stale {
            let _ = fs::remove_dir(&session_path);
        }
    }
}

fn staging_base_dir() -> Result<PathBuf> {
    #[cfg(windows)]
    if butterpollo_win_io::process::is_system() {
        let env = butterpollo_win_io::process::user_environment().map_err(|e| {
            anyhow::anyhow!("no signed-in user temp directory for clipboard staging: {e}")
        })?;
        if let Some(dir) = env
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("TEMP") || k.eq_ignore_ascii_case("TMP"))
            .map(|(_, v)| PathBuf::from(v))
            .filter(|p| !p.as_os_str().is_empty())
        {
            return Ok(dir);
        }
        if let Some(local) = env
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("LOCALAPPDATA"))
            .map(|(_, v)| PathBuf::from(v).join("Temp"))
            .filter(|p| !p.as_os_str().is_empty())
        {
            return Ok(local);
        }
        bail!("signed-in user environment has no TEMP or LOCALAPPDATA directory");
    }
    Ok(std::env::temp_dir())
}

fn ensure_real_dir(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_reparse_or_symlink(&meta) || !meta.is_dir() {
                bail!("refusing symlink or reparse point in clipboard staging path");
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(path)?;
            let meta = fs::symlink_metadata(path)?;
            if is_reparse_or_symlink(&meta) || !meta.is_dir() {
                bail!("refusing symlink or reparse point in clipboard staging path");
            }
            Ok(())
        }
        Err(err) => Err(err.into()),
    }
}

impl StagingGuard {
    pub fn create(session_tag: &str, offer_id: &str) -> Result<Self> {
        let base = staging_base_dir()?;
        Self::create_in(&base, session_tag, offer_id)
    }

    pub(crate) fn create_in(base: &Path, session_tag: &str, offer_id: &str) -> Result<Self> {
        if !is_hex_id(offer_id, 16, 128) {
            bail!("invalid clipboard file offer id");
        }
        let safe_tag: String = session_tag
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .take(32)
            .collect();
        ensure_real_dir(base)?;
        let root = base.join("rubylight-clipboard-files");
        ensure_real_dir(&root)?;
        let session_dir = root.join(if safe_tag.is_empty() {
            "session"
        } else {
            &safe_tag
        });
        ensure_real_dir(&session_dir)?;
        // Arm-time sweep of the other sessions' staging: leaves a stopped host
        // left behind, and their stale empty session directories.
        sweep_stale_staging_at(&root, &session_dir, SystemTime::now());
        // Unique random suffix prevents re-receiving the same `offer_id` from staging into
        // the active directory and then having the old `StagingGuard::drop` delete the new files.
        let leaf = session_dir.join(format!("{offer_id}-{}", &random_hex_64()[..16]));
        // A concurrent sweep or drop may remove an empty `session_dir` (a stale
        // directory being reused here, or the last leaf of a replaced guard in
        // this same session) between the ensure above and this create; re-ensure
        // and retry on the resulting NotFound instead of failing the receive.
        for attempt in 0..3 {
            ensure_real_dir(&session_dir)?;
            match fs::create_dir(&leaf) {
                Ok(()) => break,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound && attempt < 2 => {}
                Err(err) => return Err(err.into()),
            }
        }
        let meta = fs::symlink_metadata(&leaf)?;
        if is_reparse_or_symlink(&meta) || !meta.is_dir() {
            bail!("refusing symlink or reparse point in clipboard staging leaf");
        }
        LIVE_STAGING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(leaf.clone());
        Ok(Self { dir: leaf })
    }

    /// Creates each subdirectory component under `self.dir` while rejecting any reparse point
    /// or symlink along the path.
    pub fn ensure_subdir(&self, rel_dir: &Path) -> Result<()> {
        let mut cur = self.dir.clone();
        for comp in rel_dir.components() {
            let std::path::Component::Normal(seg) = comp else {
                bail!("unsafe component in clipboard staging subdirectory");
            };
            cur.push(seg);
            ensure_real_dir(&cur)?;
        }
        Ok(())
    }

    pub fn root(&self) -> &Path {
        &self.dir
    }

    /// Resolves a validated relative wire path strictly inside `self.dir`.
    pub fn safe_join(&self, rel_wire_path: &str) -> Result<PathBuf> {
        if !validate_relative_path(rel_wire_path) {
            bail!("unsafe clipboard file path: {rel_wire_path:?}");
        }
        let mut dest = self.dir.clone();
        for seg in rel_wire_path.split('/') {
            dest.push(seg);
        }
        if !dest.starts_with(&self.dir) {
            bail!("clipboard staging path escaped root");
        }
        Ok(dest)
    }

    /// Returns the deduplicated top-level paths inside `self.dir` suitable for `CF_HDROP`.
    pub fn top_level_paths(&self, offer: &FileOffer) -> Result<Vec<PathBuf>> {
        let mut seen = Vec::new();
        let mut out = Vec::new();
        for entry in &offer.files {
            if !validate_relative_path(&entry.path) {
                bail!("unsafe clipboard file path");
            }
            let top = entry.path.split('/').next().unwrap();
            let lower = top.to_ascii_lowercase();
            if !seen.contains(&lower) {
                seen.push(lower);
                out.push(self.dir.join(top));
            }
        }
        Ok(out)
    }
}

impl Drop for StagingGuard {
    fn drop(&mut self) {
        LIVE_STAGING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.dir);
        if let Ok(meta) = fs::symlink_metadata(&self.dir)
            && !is_reparse_or_symlink(&meta)
            && meta.is_dir()
        {
            let _ = fs::remove_dir_all(&self.dir);
            // The session directory goes too, once its last leaf is gone;
            // `remove_dir` fails while another live leaf remains.
            if let Some(parent) = self.dir.parent() {
                let _ = fs::remove_dir(parent);
            }
        }
    }
}

pub(crate) fn is_reparse_or_symlink(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

fn file_mtime(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

fn collect_safe_entries(
    roots: &[PathBuf],
) -> Result<(Vec<FileOfferEntry>, Vec<Option<PathBuf>>, u64)> {
    if roots.is_empty() {
        bail!("no clipboard files to offer");
    }
    let mut entries = Vec::new();
    let mut paths = Vec::new();
    let mut total_size: u64 = 0;

    for root in roots {
        let meta = fs::symlink_metadata(root)?;
        if is_reparse_or_symlink(&meta) {
            bail!("symlinks and reparse points are not offered over clipboard sync");
        }
        let Some(name) = root.file_name().and_then(|n| n.to_str()) else {
            bail!("clipboard root path has no valid UTF-8 file name");
        };
        if !validate_relative_path(name) {
            bail!("clipboard file name is unsafe: {name:?}");
        }
        if meta.is_file() {
            if entries.len() >= MAX_CLIPBOARD_FILES {
                bail!("clipboard file count exceeds limit ({MAX_CLIPBOARD_FILES})");
            }
            let size = meta.len();
            total_size = total_size
                .checked_add(size)
                .filter(|&s| s <= MAX_CLIPBOARD_FILE_TOTAL_BYTES)
                .ok_or_else(|| anyhow::anyhow!("clipboard files exceed total size limit"))?;
            entries.push(FileOfferEntry {
                path: name.to_owned(),
                size,
                dir: false,
                mtime: file_mtime(&meta),
            });
            paths.push(Some(root.clone()));
        } else if meta.is_dir() {
            walk_dir_safe(root, name, 1, &mut entries, &mut paths, &mut total_size)?;
        }
    }
    if entries.is_empty() {
        bail!("no regular files or directories to offer");
    }
    Ok((entries, paths, total_size))
}

fn walk_dir_safe(
    dir: &Path,
    rel_prefix: &str,
    depth: usize,
    entries: &mut Vec<FileOfferEntry>,
    paths: &mut Vec<Option<PathBuf>>,
    total_size: &mut u64,
) -> Result<()> {
    if depth > 32 {
        bail!("clipboard directory nesting exceeds depth limit");
    }
    if entries.len() >= MAX_CLIPBOARD_FILES {
        bail!("clipboard file count exceeds limit ({MAX_CLIPBOARD_FILES})");
    }
    let dir_meta = fs::symlink_metadata(dir)?;
    entries.push(FileOfferEntry {
        path: rel_prefix.to_owned(),
        size: 0,
        dir: true,
        mtime: file_mtime(&dir_meta),
    });
    paths.push(None);

    let mut children: Vec<fs::DirEntry> = fs::read_dir(dir)?.filter_map(|e| e.ok()).collect();
    children.sort_by_key(|e| e.file_name());
    for child in children {
        let child_path = dir.join(child.file_name());
        let Ok(meta) = fs::symlink_metadata(&child_path) else {
            continue;
        };
        // Skip nested symlinks / junctions / mount points silently as a security boundary.
        if is_reparse_or_symlink(&meta) {
            continue;
        }
        let Some(name) = child.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let wire_rel = format!("{rel_prefix}/{name}");
        if !validate_relative_path(&wire_rel) {
            continue;
        }
        if meta.is_dir() {
            walk_dir_safe(
                &child_path,
                &wire_rel,
                depth + 1,
                entries,
                paths,
                total_size,
            )?;
        } else if meta.is_file() {
            if entries.len() >= MAX_CLIPBOARD_FILES {
                bail!("clipboard file count exceeds limit ({MAX_CLIPBOARD_FILES})");
            }
            let size = meta.len();
            *total_size = total_size
                .checked_add(size)
                .filter(|&s| s <= MAX_CLIPBOARD_FILE_TOTAL_BYTES)
                .ok_or_else(|| anyhow::anyhow!("clipboard files exceed total size limit"))?;
            entries.push(FileOfferEntry {
                path: wire_rel,
                size,
                dir: false,
                mtime: file_mtime(&meta),
            });
            paths.push(Some(child_path));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blobs_are_device_isolated_and_bounded() {
        let store = ClipboardBlobs::new();
        let b1 = store
            .insert_blob("dev-a", "image/png", vec![1, 2, 3, 4], 1024)
            .unwrap();
        assert_eq!(store.get_blob("dev-a", &b1.id).unwrap().1, vec![1, 2, 3, 4]);
        assert!(store.get_blob("dev-b", &b1.id).is_none());
        assert!(
            store
                .insert_blob("dev-a", "image/png", vec![0; 2048], 1024)
                .is_err()
        );

        store.release_device("dev-a");
        assert!(store.get_blob("dev-a", &b1.id).is_none());

        // Cancelling device tickets immediately wakes blocked chunk waiters.
        let (_ticket, rx) = store.register_chunk_ticket("dev-a", 1024);
        store.cancel_device_tickets("dev-a");
        assert!(
            rx.recv_timeout(Duration::from_millis(50))
                .expect("waiter must wake immediately on cancel")
                .is_err()
        );
    }

    #[test]
    fn release_device_blobs_frees_only_target_device_blobs_and_keeps_offers() {
        let tmp = TempDir::new("release-blobs");
        let file = tmp.path().join("doc.txt");
        fs::write(&file, b"hello").unwrap();

        let store = ClipboardBlobs::new();
        let a_blob = store
            .insert_blob("dev-a", "image/png", vec![1u8; 256], 1024)
            .unwrap();
        let b_blob = store
            .insert_blob("dev-b", "image/png", vec![2u8; 128], 1024)
            .unwrap();
        let offer = store
            .register_host_offer("dev-a", std::slice::from_ref(&file))
            .unwrap();
        let (_ticket, rx) = store.register_chunk_ticket("dev-a", 1024);

        store.release_device_blobs("dev-a");

        assert!(store.get_blob("dev-a", &a_blob.id).is_none());
        assert_eq!(store.get_blob("dev-b", &b_blob.id).unwrap().1.len(), 128);
        assert_eq!(store.inner.lock().unwrap().total_blob_bytes, 128);
        // Non-expired file-offer metadata stays available across quick reconnects.
        assert!(store.host_offer_file("dev-a", &offer.id, 0).is_some());
        assert!(
            rx.recv_timeout(Duration::from_millis(50))
                .expect("waiter must wake on stream teardown")
                .is_err()
        );

        // Releasing the last remaining device shrinks the queue to zero capacity.
        store.release_device_blobs("dev-b");
        let inner = store.inner.lock().unwrap();
        assert_eq!(inner.total_blob_bytes, 0);
        assert!(inner.blobs.is_empty());
        assert_eq!(inner.blobs.capacity(), 0);
    }

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(label: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "rl-clip-blobs-{label}-{}-{}",
                std::process::id(),
                &random_hex_64()[..16]
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn host_offer_collects_directory_tree_and_enforces_device_isolation() {
        let tmp = TempDir::new("offer");
        let sub = tmp.path().join("folder");
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("hello.txt"), b"hello").unwrap();

        let store = ClipboardBlobs::new();
        let offer = store
            .register_host_offer("dev-a", std::slice::from_ref(&sub))
            .unwrap();
        assert_eq!(offer.total_size, 5);
        assert_eq!(offer.files.len(), 2);
        assert!(offer.files[0].dir);
        assert_eq!(offer.files[1].path, "folder/hello.txt");

        assert!(store.host_offer_file("dev-a", &offer.id, 0).is_none()); // dir
        let (path, size) = store.host_offer_file("dev-a", &offer.id, 1).unwrap();
        assert_eq!(size, 5);
        assert_eq!(fs::read(path).unwrap(), b"hello");
        assert!(store.host_offer_file("dev-b", &offer.id, 1).is_none());
    }

    #[test]
    fn staging_guard_rejects_traversal_and_cleans_up_on_drop() {
        let offer_id = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let root_path;
        {
            let guard = StagingGuard::create("test-sess", offer_id).unwrap();
            root_path = guard.root().to_path_buf();
            assert!(guard.safe_join("../escape.txt").is_err());
            assert!(guard.safe_join("CON").is_err());
            let ok = guard.safe_join("dir/a.txt").unwrap();
            fs::create_dir_all(ok.parent().unwrap()).unwrap();
            fs::write(&ok, b"staged").unwrap();
            assert!(ok.exists());
        }
        assert!(
            !root_path.exists(),
            "StagingGuard drop must remove temp staging directory"
        );
    }

    #[test]
    fn re_receiving_same_offer_id_uses_unique_dir_and_preserves_new_files() {
        let offer_id = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
        let first = StagingGuard::create("same-sess", offer_id).unwrap();
        let first_file = first.safe_join("a.txt").unwrap();
        fs::write(&first_file, b"v1").unwrap();

        let second = StagingGuard::create("same-sess", offer_id).unwrap();
        assert_ne!(first.root(), second.root());
        let second_file = second.safe_join("a.txt").unwrap();
        fs::write(&second_file, b"v2").unwrap();

        // Dropping the old guard (as `self.staging = Some(guard)` does) must not remove new files.
        drop(first);
        assert!(!first_file.exists());
        assert_eq!(fs::read(&second_file).unwrap(), b"v2");
    }

    #[test]
    fn staging_sweep_removes_stale_leaves_but_never_live_or_current_ones() {
        let tmp = TempDir::new("staging-sweep");
        let root = tmp.path().join("rubylight-clipboard-files");
        let keep_session = root.join("current");
        let other_session = root.join("other");
        let stale_leaf = other_session.join("stale-leaf");
        let live_leaf = other_session.join("live-leaf");
        let current_leaf = keep_session.join("current-leaf");
        let empty_session = root.join("empty");
        for dir in [&stale_leaf, &live_leaf, &current_leaf, &empty_session] {
            fs::create_dir_all(dir).unwrap();
        }
        LIVE_STAGING.lock().unwrap().insert(live_leaf.clone());
        let now = SystemTime::now();
        sweep_stale_staging_at(&root, &keep_session, now);
        assert!(
            stale_leaf.exists() && live_leaf.exists() && current_leaf.exists(),
            "fresh leaves stay"
        );
        assert!(
            empty_session.exists(),
            "a fresh empty session directory stays: a concurrent creation may \
             have ensured it but not yet placed its leaf"
        );
        sweep_stale_staging_at(
            &root,
            &keep_session,
            now + Duration::from_secs(25 * 60 * 60),
        );
        assert!(!stale_leaf.exists(), "an unheld stale leaf is swept");
        assert!(
            !empty_session.exists(),
            "a stale empty session directory is swept"
        );
        assert!(live_leaf.exists(), "a live guard's leaf is never swept");
        assert!(current_leaf.exists(), "the current session is never swept");
        LIVE_STAGING.lock().unwrap().remove(&live_leaf);
    }
}
