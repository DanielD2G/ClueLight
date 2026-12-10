//! Clipboard sync (0x5508), compatible with Moonlight V+ and Foundation Sunshine
//! (`rubylight_protocol::clipboard_sync`, after https://github.com/qiin2333/moonlight-vplus
//! and https://github.com/AlkaidLab/foundation-sunshine, GPL-3.0):
//! - Automatic live bidirectional text and PNG image sync (inline up to 60 KiB, out-of-band
//!   `KIND_REF` via `/api/v1/clipboard/blob` up to `clipboard_image_max_mb`).
//! - Compound text+image clipboard entries via token-grouped bursts (`KIND_TEXT` then
//!   `KIND_PNG`/`KIND_REF` sharing a non-zero token).
//! - Echo-loop suppression using both sent tokens AND canonical content/pixel RGBA hashes
//!   (surviving Windows `CF_DIBV5` re-encoding).
//! - Bidirectional OS clipboard file copy/paste (`CF_HDROP` <-> `KIND_FILES` + on-demand
//!   `KIND_FILE_CHUNK_REQ`), gated by `file_transfer` + `FILE_DOWNLOAD`/`FILE_UPLOAD` +
//!   clipboard permissions, with automatic temp-staging cleanup.

use std::collections::VecDeque;
use std::fs;
use std::io::Write;
use std::net::UdpSocket;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use butterpollo_config::config::Config;
use butterpollo_session::clipboard_image::{self, ImageError};
use butterpollo_session::native::{FILE_DOWNLOAD, FILE_UPLOAD};
use butterpollo_session::session::Warnings;
use butterpollo_session::state::Client;
use rubylight_protocol::clipboard_sync::{
    BlobRef, DEFAULT_FILE_CHUNK_BYTES, FileChunkRequest, FileOffer, Frame, INLINE_THRESHOLD_BYTES,
    KIND_FILE_CHUNK_REQ, KIND_FILES, KIND_PNG, KIND_REF, KIND_TEXT, MAX_BLOB_BYTES,
    MAX_PAYLOAD_BYTES, MIME_FILE_OFFER, MIME_PNG, content_hash_bytes, content_hash_file_offer,
    content_hash_rgba, content_hash_text,
};

use super::clipboard_blobs::{CLIPBOARD_BLOBS, StagingGuard};
use crate::state::Session;

/// "Write to the clipboard": the device's copies.
const WRITE: u32 = 1 << 16;
/// "Read the clipboard": the PC's copies.
const READ: u32 = 1 << 17;
/// View access, either bit, as `/actions/clipboard` requires.
const VIEW: u32 = (1 << 25) | (1 << 26);
/// How often the worker looks at the clipboard's change count.
const POLL: Duration = Duration::from_millis(250);
/// How long a sent token or content hash suppresses echoes.
const ECHO: Duration = Duration::from_secs(5);
/// The most tokens / hashes kept for [`ECHO`].
const ECHO_TOKENS: usize = 16;
/// Max queued outbound frames in [`Outbox`].
const OUTBOX_LIMIT: usize = 16;
/// Window during which a `KIND_TEXT` frame can pair with a same-token image frame.
const COMPOUND_WINDOW: Duration = Duration::from_secs(10);
/// The stream card's warning code.
const WARNING: &str = "clipboard_sync";

/// What a device may do with the clipboard on this stream.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Allowed {
    /// Its copies go on the PC's clipboard.
    pub write: bool,
    /// The PC's copies go to it.
    pub read: bool,
    /// The largest image either way while `clipboard_image` is on (up to `clipboard_image_max_mb`).
    pub png: Option<usize>,
    /// Whether host-copied OS files (`CF_HDROP`) may be offered to this device.
    pub files_read: bool,
    /// Whether client-copied OS files (`KIND_FILES`) may be materialized on this PC's clipboard.
    pub files_write: bool,
}

impl Allowed {
    pub fn any(&self) -> bool {
        self.write || self.read
    }
}

/// What `client` may do on a stream with the effective `config`.
pub fn allowed(config: &Config, client: &Client) -> Allowed {
    if client.perm & VIEW == 0
        || butterpollo_session::background::enabled(config)
        || crate::nucleus::player(config)
    {
        return Allowed::default();
    }
    let write = client.allows(WRITE);
    let read = client.allows(READ);
    let png = config.clipboard_image().then(|| {
        usize::try_from(config.clipboard_image_max_bytes())
            .unwrap_or(MAX_BLOB_BYTES)
            .min(MAX_BLOB_BYTES)
    });
    let ft = config.file_transfer();
    Allowed {
        write,
        read,
        png,
        files_read: ft && read && client.allows(FILE_DOWNLOAD),
        files_write: ft && write && client.allows(FILE_UPLOAD),
    }
}

/// One clipboard item queued for the worker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Item {
    Text(String),
    Png(Vec<u8>),
    TextAndPng {
        text: String,
        png: Vec<u8>,
    },
    BlobRef {
        reference: BlobRef,
        compound_text: Option<String>,
    },
    Files(FileOffer),
}

#[cfg(test)]
impl Item {
    fn frame(self, token: u32) -> Frame {
        let (kind, payload) = match self {
            Item::Text(text) => (KIND_TEXT, text.into_bytes()),
            Item::Png(png) => (KIND_PNG, png),
            Item::TextAndPng { png, .. } => (KIND_PNG, png),
            Item::BlobRef { reference, .. } => (
                KIND_REF,
                reference.encode_json().unwrap_or_default().into_bytes(),
            ),
            Item::Files(offer) => (
                KIND_FILES,
                offer.encode_json().unwrap_or_default().into_bytes(),
            ),
        };
        Frame {
            kind,
            token,
            payload,
        }
    }
}

/// Why a frame from the device was not put on the clipboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    /// The device may neither read nor write the clipboard here.
    Nothing,
    /// The device may not write the clipboard.
    Write,
    /// `clipboard_image` is off.
    Images,
    /// An image or file offer over the host's configured limit.
    TooLarge,
    /// A malformed or unauthorized `KIND_REF` blob reference.
    Reference,
    /// Text that is not UTF-8 or holds a NUL.
    Text,
    /// A file offer refused because file transfer / upload permission is off or offer invalid.
    Files,
    /// A kind this host does not define.
    Kind(u8),
}

impl Refused {
    fn bit(self) -> u32 {
        match self {
            Refused::Nothing => 1,
            Refused::Write => 2,
            Refused::Images => 4,
            Refused::TooLarge => 8,
            Refused::Reference => 16,
            Refused::Text => 32,
            Refused::Files => 64,
            Refused::Kind(_) => 128,
        }
    }
    fn reason(self) -> &'static str {
        match self {
            Refused::Nothing => "the device may not read or write the clipboard on this stream",
            Refused::Write => "the device may not write the clipboard",
            Refused::Images => "the image clipboard is off on this host",
            Refused::TooLarge => "the copy is over the host's size limit",
            Refused::Reference => "the clipboard blob reference is invalid or unavailable",
            Refused::Text => "the text is not UTF-8 or holds a NUL",
            Refused::Files => "clipboard file transfer is off, not permitted, or invalid",
            Refused::Kind(_) => "the kind is unknown",
        }
    }
}

/// What a frame from the device asks for.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Accepted {
    /// Nothing: a hello, or a copy this host sent coming back.
    Nothing,
    /// Put this on the clipboard.
    Write(Item),
    /// Not a frame.
    Invalid,
    Refused(Refused),
}

/// A frame's item, `None` for a hello, which only starts the PC's copies.
fn inbound(frame: Frame, allowed: &Allowed) -> Result<Option<(u32, Item)>, Refused> {
    if !allowed.any() {
        return Err(Refused::Nothing);
    }
    if frame.is_hello() {
        return Ok(None);
    }
    if !allowed.write {
        return Err(Refused::Write);
    }
    let token = frame.token;
    match frame.kind {
        KIND_TEXT => match String::from_utf8(frame.payload) {
            Ok(text) if !text.contains('\0') => Ok(Some((token, Item::Text(text)))),
            _ => Err(Refused::Text),
        },
        KIND_PNG => match allowed.png {
            None => Err(Refused::Images),
            Some(max) if frame.payload.len() > max => Err(Refused::TooLarge),
            Some(_) => Ok(Some((token, Item::Png(frame.payload)))),
        },
        KIND_REF => {
            let Some(reference) = BlobRef::decode_json(&frame.payload) else {
                return Err(Refused::Reference);
            };
            if reference.mime == MIME_PNG {
                match allowed.png {
                    None => return Err(Refused::Images),
                    Some(max) if reference.size > max as u64 => return Err(Refused::TooLarge),
                    Some(_) => {}
                }
            } else if reference.mime == MIME_FILE_OFFER {
                if !allowed.files_write {
                    return Err(Refused::Files);
                }
            } else {
                return Err(Refused::Reference);
            }
            Ok(Some((
                token,
                Item::BlobRef {
                    reference,
                    compound_text: None,
                },
            )))
        }
        KIND_FILES => {
            if !allowed.files_write {
                return Err(Refused::Files);
            }
            let Some(offer) = FileOffer::decode_json(&frame.payload) else {
                return Err(Refused::Files);
            };
            Ok(Some((token, Item::Files(offer))))
        }
        kind => Err(Refused::Kind(kind)),
    }
}

/// The clipboard the worker uses: this PC's, or a fake in tests.
pub trait Clipboard: Send + 'static {
    /// The change count, which every new content raises.
    fn sequence(&self) -> u32;
    /// The text, empty while there is none.
    fn read(&self) -> Result<String>;
    /// The image as PNG of at most `max_bytes`, as `clipboard::read_png`.
    fn read_png(&self, max_bytes: usize) -> Result<Option<Vec<u8>>>;
    fn write(&self, text: &str) -> Result<()>;
    fn write_png(&self, png: &[u8]) -> Result<()>;
    /// Atomic compound write of text + PNG. Defaults to writing the PNG alone for legacy fakes.
    fn write_text_and_png(&self, text: &str, png: &[u8]) -> Result<()> {
        let _ = text;
        self.write_png(png)
    }
    /// Local file paths on the clipboard (`CF_HDROP`). Empty when none.
    fn read_files(&self) -> Result<Vec<PathBuf>> {
        Ok(Vec::new())
    }
    /// Places local file paths on the clipboard (`CF_HDROP`).
    fn write_files(&self, _paths: &[PathBuf]) -> Result<()> {
        bail!("file clipboard not supported by this backend")
    }
}

/// This PC's clipboard.
#[cfg(not(any(test, feature = "test-support")))]
struct System;
#[cfg(not(any(test, feature = "test-support")))]
impl Clipboard for System {
    fn sequence(&self) -> u32 {
        butterpollo_win_io::clipboard::sequence()
    }
    fn read(&self) -> Result<String> {
        butterpollo_win_io::clipboard::read()
    }
    fn read_png(&self, max_bytes: usize) -> Result<Option<Vec<u8>>> {
        butterpollo_win_io::clipboard::read_png(max_bytes)
    }
    fn write(&self, text: &str) -> Result<()> {
        butterpollo_win_io::clipboard::write(text)
    }
    fn write_png(&self, png: &[u8]) -> Result<()> {
        butterpollo_win_io::clipboard::write_png(png)
    }
    fn write_text_and_png(&self, text: &str, png: &[u8]) -> Result<()> {
        butterpollo_win_io::clipboard::write_text_and_png(text, png)
    }
    fn read_files(&self) -> Result<Vec<PathBuf>> {
        butterpollo_win_io::clipboard::read_files()
    }
    fn write_files(&self, paths: &[PathBuf]) -> Result<()> {
        butterpollo_win_io::clipboard::write_files(paths)
    }
}
#[cfg(not(any(test, feature = "test-support")))]
fn system() -> impl Clipboard {
    System
}
/// Tests never touch the clipboard of the PC running them.
#[cfg(any(test, feature = "test-support"))]
fn system() -> impl Clipboard {
    tests::FAKE.clone()
}

/// The device's copies for the worker. Only the newest waits: it replaces
/// one the worker has not taken yet, so a device sending faster than the
/// clipboard takes them holds one copy here rather than all of them.
#[derive(Default)]
struct Inbox {
    /// The waiting copy, and whether the peer has gone.
    slot: Mutex<(Option<Item>, bool)>,
    ready: Condvar,
}
/// The peer has gone, and no copy waits.
#[derive(Debug, PartialEq)]
struct Closed;
impl Inbox {
    fn put(&self, item: Item) {
        self.slot.lock().unwrap().0 = Some(item);
        self.ready.notify_one();
    }
    fn close(&self) {
        self.slot.lock().unwrap().1 = true;
        self.ready.notify_one();
    }
    /// The waiting copy, after up to `timeout` for one.
    fn take(&self, timeout: Duration) -> Result<Option<Item>, Closed> {
        let slot = self.slot.lock().unwrap();
        let (mut slot, _) = self
            .ready
            .wait_timeout_while(slot, timeout, |(item, closed)| item.is_none() && !*closed)
            .unwrap();
        match slot.0.take() {
            Some(item) => Ok(Some(item)),
            None if slot.1 => Err(Closed),
            None => Ok(None),
        }
    }
}
/// The control loop's end of an [`Inbox`]: closes it and cancels pending chunk pull tickets
/// when the peer goes, so the worker exits immediately instead of waiting on a chunk timeout.
struct Mailbox {
    inbox: Arc<Inbox>,
    device_uuid: String,
}
impl Drop for Mailbox {
    fn drop(&mut self) {
        self.inbox.close();
        CLIPBOARD_BLOBS.cancel_device_tickets(&self.device_uuid);
    }
}

/// A peer's clipboard sync, in the control loop.
#[derive(Default)]
pub(crate) struct PeerSync {
    /// The worker's inbox of the device's copies, from the first frame.
    worker: Option<Mailbox>,
    /// Outbound clipboard frames (PC copies, compound bursts, chunk requests), shared with worker.
    outbox: Arc<Outbox>,
    /// Tokens of the PC's copies sent, with when.
    sent: VecDeque<(u32, Instant)>,
    /// Most recent inbound text frame sharing a non-zero token, so a following image
    /// frame with the same token upgrades into one compound `TextAndPng` write.
    pending_compound: Option<(u32, String, Instant)>,
    /// [`Refused::bit`]s warned about once.
    warned: u32,
}

/// Outbound clipboard frames shared between the worker and the control loop.
#[derive(Default)]
struct Outbox {
    frames: Mutex<VecDeque<Frame>>,
    queued: AtomicBool,
}

impl Outbox {
    fn put(&self, frame: Frame) {
        let mut q = self.frames.lock().unwrap();
        if q.len() >= OUTBOX_LIMIT {
            q.pop_front();
        }
        q.push_back(frame);
        self.queued.store(true, Ordering::Release);
    }

    fn take(&self) -> Option<Frame> {
        let mut q = self.frames.lock().unwrap();
        let taken = q.pop_front();
        if q.is_empty() {
            self.queued.store(false, Ordering::Release);
        }
        taken
    }

    fn queued(&self) -> bool {
        self.queued.load(Ordering::Acquire)
    }
}

impl PeerSync {
    /// Takes a frame from the device (0x5508): starts the worker on the first, and puts its
    /// item on the clipboard. A refusal is warned about once per peer and kind.
    pub(crate) fn receive(
        &mut self,
        s: &Session,
        payload: &[u8],
        allowed: Allowed,
        wake: &Arc<UdpSocket>,
    ) {
        let accepted = self.accept(payload, &allowed, Instant::now());
        if !matches!(
            accepted,
            Accepted::Invalid | Accepted::Refused(Refused::Nothing)
        ) && self.worker.is_none()
        {
            tracing::info!(
                client = %s.launch.client.name,
                write = allowed.write,
                read = allowed.read,
                images = allowed.png.is_some(),
                files_read = allowed.files_read,
                files_write = allowed.files_write,
                "clipboard sync"
            );
            let inbox = Arc::new(Inbox::default());
            let items = Mailbox {
                inbox: inbox.clone(),
                device_uuid: s.launch.client.uuid.clone(),
            };
            let worker = inbox;
            let watch = Watch::for_device(
                system(),
                allowed,
                s.launch.client.uuid.clone(),
                s.launch.id.clone(),
            );
            let outbox = self.outbox.clone();
            let (client, warnings, wake) = (
                s.launch.client.name.clone(),
                s.launch.warnings.clone(),
                wake.clone(),
            );
            match std::thread::Builder::new()
                .name("clipboard sync".into())
                .spawn(move || run(watch, worker, outbox, wake, &client, &warnings))
            {
                Ok(_) => self.worker = Some(items),
                Err(e) => {
                    tracing::warn!(error = %e, "clipboard sync worker not started");
                    s.launch.warnings.set(
                        WARNING,
                        format!(
                            "Clipboard sync is off for this stream: its worker did not start ({e})."
                        ),
                    );
                }
            }
        }
        match accepted {
            Accepted::Nothing => {}
            Accepted::Invalid => {
                tracing::debug!(len = payload.len(), "invalid clipboard sync frame")
            }
            Accepted::Write(item) => {
                if let Some(worker) = &self.worker {
                    worker.inbox.put(item);
                }
            }
            Accepted::Refused(refused) => {
                if self.warned & refused.bit() != 0 {
                    return;
                }
                self.warned |= refused.bit();
                tracing::warn!(
                    client = %s.launch.client.name,
                    ?refused,
                    "clipboard sync refused: {}",
                    refused.reason()
                );
                if matches!(refused, Refused::Nothing | Refused::Write) {
                    s.launch.warnings.set(
                        WARNING,
                        "The device's copies do not reach this PC's clipboard: it lacks the clipboard permission here.",
                    );
                }
            }
        }
    }

    /// What a frame from the device asks for, `now` dropping old tokens.
    fn accept(&mut self, payload: &[u8], allowed: &Allowed, now: Instant) -> Accepted {
        let Some(frame) = Frame::decode(payload) else {
            return Accepted::Invalid;
        };
        self.sent
            .retain(|(_, at)| now.saturating_duration_since(*at) < ECHO);
        if self.sent.iter().any(|(token, _)| *token == frame.token) {
            return Accepted::Nothing;
        }
        if let Some((_, _, at)) = &self.pending_compound
            && now.saturating_duration_since(*at) >= COMPOUND_WINDOW
        {
            self.pending_compound = None;
        }
        match inbound(frame, allowed) {
            Ok(None) => Accepted::Nothing,
            Ok(Some((token, item))) => {
                let item = match item {
                    Item::Text(text) => {
                        if token != 0 {
                            self.pending_compound = Some((token, text.clone(), now));
                        } else {
                            self.pending_compound = None;
                        }
                        Item::Text(text)
                    }
                    Item::Png(png) => {
                        if token != 0
                            && self
                                .pending_compound
                                .as_ref()
                                .is_some_and(|(t, _, _)| *t == token)
                        {
                            let (_, text, _) = self.pending_compound.take().unwrap();
                            Item::TextAndPng { text, png }
                        } else {
                            self.pending_compound = None;
                            Item::Png(png)
                        }
                    }
                    Item::BlobRef { reference, .. } => {
                        let compound_text = if token != 0
                            && reference.mime == MIME_PNG
                            && self
                                .pending_compound
                                .as_ref()
                                .is_some_and(|(t, _, _)| *t == token)
                        {
                            self.pending_compound.take().map(|(_, text, _)| text)
                        } else {
                            self.pending_compound = None;
                            None
                        };
                        Item::BlobRef {
                            reference,
                            compound_text,
                        }
                    }
                    other => {
                        self.pending_compound = None;
                        other
                    }
                };
                Accepted::Write(item)
            }
            Err(refused) => Accepted::Refused(refused),
        }
    }

    /// The PC's newest copy as a frame to send, its token kept for [`ECHO`]. `may_read` is
    /// asked for each copy, not once for the stream: a guest made view only (or that lost its
    /// keyboard-and-mouse permission) gets no more of the PC's copies, and the copy is dropped.
    pub(crate) fn take(
        &mut self,
        now: Instant,
        may_read: impl FnOnce() -> bool,
    ) -> Option<Vec<u8>> {
        let frame = self.outbox.take()?;
        if !may_read() {
            return None;
        }
        if frame.kind != KIND_FILE_CHUNK_REQ {
            if self.sent.len() == ECHO_TOKENS {
                self.sent.pop_front();
            }
            self.sent.push_back((frame.token, now));
        }
        frame.encode()
    }

    /// Whether the control loop should look for a copy.
    pub(crate) fn queued(&self) -> bool {
        self.outbox.queued()
    }
}

/// Computes canonical pixel hash for PNG bytes (falling back to byte hash if decode fails).
fn png_content_hash(png: &[u8]) -> u64 {
    match clipboard_image::decode_png(png) {
        Ok(img) => content_hash_rgba(img.width, img.height, &img.rgba),
        Err(_) => content_hash_bytes(KIND_PNG, png),
    }
}

/// Bounded echo-suppression cache keyed by canonical content/pixel hashes.
#[derive(Default)]
struct HashEchoCache {
    entries: VecDeque<(u64, Instant)>,
}

impl HashEchoCache {
    fn record(&mut self, hash: u64, now: Instant) {
        self.prune(now);
        if self.entries.iter().any(|(h, _)| *h == hash) {
            return;
        }
        if self.entries.len() >= ECHO_TOKENS {
            self.entries.pop_front();
        }
        self.entries.push_back((hash, now));
    }

    fn contains(&mut self, hash: u64, now: Instant) -> bool {
        self.prune(now);
        self.entries.iter().any(|(h, _)| *h == hash)
    }

    fn prune(&mut self, now: Instant) {
        self.entries
            .retain(|(_, at)| now.saturating_duration_since(*at) < ECHO);
    }
}

/// A file offer downloading on its own thread (see [`Watch::write`]), with the
/// item it was queued for, so the poll worker can tell a superseded offer apart.
struct PendingFiles {
    rx: std::sync::mpsc::Receiver<Result<(StagingGuard, Vec<PathBuf>)>>,
    resolved: Item,
}

/// The worker's view of the clipboard.
struct Watch<C> {
    clipboard: C,
    allowed: Allowed,
    device_uuid: String,
    session_id: String,
    /// The change count last seen; the clipboard's content then is not sent.
    seen: u32,
    /// Per-session random mask XORed into sequence tokens on outgoing frames.
    token_salt: u32,
    /// The item last synced either way, which is not synced again.
    last: Option<Item>,
    /// Canonical content/pixel hashes written recently (survives DIBV5 re-encoding).
    recent_hashes: HashEchoCache,
    /// Active temp-staging directory for client-copied files materialized on this PC.
    staging: Option<StagingGuard>,
    /// A file offer still downloading on its own thread; at most one at a time.
    pending_files: Option<PendingFiles>,
    /// Whether an item too large to send was warned about.
    warned_large: bool,
    /// Whether a copy kept back for want of the read permission was warned about.
    warned_unread: bool,
}

impl<C: Clipboard> Watch<C> {
    #[cfg(test)]
    fn new(clipboard: C, allowed: Allowed) -> Self {
        Self::for_device(
            clipboard,
            allowed,
            "test-device".into(),
            "test-session".into(),
        )
    }

    /// From the clipboard as it is now, which stays on this PC.
    fn for_device(clipboard: C, allowed: Allowed, device_uuid: String, session_id: String) -> Self {
        let seen = clipboard.sequence();
        let token_salt = loop {
            let candidate = rand::random::<u32>();
            if candidate != 0 {
                break candidate;
            }
        };
        Self {
            clipboard,
            allowed,
            device_uuid,
            session_id,
            seen,
            token_salt,
            last: None,
            recent_hashes: HashEchoCache::default(),
            staging: None,
            pending_files: None,
            warned_large: false,
            warned_unread: false,
        }
    }

    fn next_token(&self, sequence: u32) -> u32 {
        let t = sequence ^ self.token_salt;
        if t == 0 { 1 } else { t }
    }

    /// Puts the device's copy on the clipboard, unless it is what was last synced.
    fn write(
        &mut self,
        item: Item,
        outbox: Option<Arc<Outbox>>,
        wake: Option<Arc<UdpSocket>>,
    ) -> Result<()> {
        let now = Instant::now();
        let resolved = match item {
            Item::BlobRef {
                reference,
                compound_text,
            } => {
                let Some((mime, data)) = CLIPBOARD_BLOBS.get_blob(&self.device_uuid, &reference.id)
                else {
                    bail!("clipboard blob {} not found for device", reference.id);
                };
                if mime != reference.mime {
                    bail!(
                        "clipboard blob {} mime mismatch: stored {mime:?}, reference {:?}",
                        reference.id,
                        reference.mime
                    );
                }
                if mime == MIME_PNG {
                    if let Some(text) = compound_text {
                        Item::TextAndPng { text, png: data }
                    } else {
                        Item::Png(data)
                    }
                } else if mime == MIME_FILE_OFFER {
                    let Some(offer) = FileOffer::decode_json(&data) else {
                        bail!(
                            "clipboard blob {} contained invalid file offer",
                            reference.id
                        );
                    };
                    Item::Files(offer)
                } else {
                    bail!("unsupported clipboard blob mime {mime:?}");
                }
            }
            other => other,
        };

        if self.last.as_ref() == Some(&resolved) {
            return Ok(());
        }
        match &resolved {
            Item::Text(text) => {
                self.recent_hashes.record(content_hash_text(text), now);
                self.clipboard.write(text)?;
                self.staging = None;
            }
            Item::Png(png) => {
                self.recent_hashes.record(png_content_hash(png), now);
                self.clipboard.write_png(png)?;
                self.staging = None;
            }
            Item::TextAndPng { text, png } => {
                self.recent_hashes.record(content_hash_text(text), now);
                self.recent_hashes.record(png_content_hash(png), now);
                self.clipboard.write_text_and_png(text, png)?;
                self.staging = None;
            }
            Item::Files(offer) => {
                let (Some(outbox), Some(wake)) = (outbox, wake) else {
                    bail!("cannot materialize file offer without control channel");
                };
                if self.pending_files.is_some() {
                    bail!("another clipboard file offer is still arriving; this one is dropped");
                }
                self.recent_hashes
                    .record(content_hash_file_offer(offer), now);
                // Materializing pulls chunk after chunk from the device, however
                // slowly it answers: on its own thread, so text and image copies
                // keep flowing behind it instead of queueing for hours. The poll
                // worker applies the finished download (apply_materialized), unless
                // a newer copy has since replaced this one.
                let (tx, rx) = std::sync::mpsc::channel();
                let device_uuid = self.device_uuid.clone();
                let session_id = self.session_id.clone();
                let offer = offer.clone();
                let spawned = std::thread::Builder::new()
                    .name("clipboard files".into())
                    .spawn(move || {
                        let result = materialize_client_offer(
                            &device_uuid,
                            &session_id,
                            &offer,
                            &outbox,
                            &wake,
                        );
                        let _ = tx.send(result);
                    });
                spawned.map_err(|e| {
                    anyhow::anyhow!("could not start the clipboard file download: {e}")
                })?;
                self.pending_files = Some(PendingFiles {
                    rx,
                    resolved: resolved.clone(),
                });
            }
            Item::BlobRef { .. } => unreachable!(),
        }
        self.seen = self.clipboard.sequence();
        self.last = Some(resolved);
        Ok(())
    }

    /// Applies a finished file download from its thread: the guard becomes the
    /// staging one and the files go on the clipboard, unless a newer copy has
    /// superseded this offer meanwhile (then the staged files are dropped).
    fn apply_materialized(&mut self) {
        let result = {
            let Some(pending) = &self.pending_files else {
                return;
            };
            pending.rx.try_recv()
        };
        match result {
            Ok(Ok((guard, top_paths))) => {
                let pending = self.pending_files.take().expect("checked above");
                if self.last.as_ref() == Some(&pending.resolved) {
                    match self.clipboard.write_files(&top_paths) {
                        Ok(()) => self.staging = Some(guard),
                        Err(e) => tracing::warn!(
                            client = %self.device_uuid,
                            error = %format!("{e:#}"),
                            "clipboard sync: the device's files could not be put on the clipboard"
                        ),
                    }
                }
            }
            Ok(Err(e)) => {
                self.pending_files = None;
                tracing::warn!(
                    client = %self.device_uuid,
                    error = %format!("{e:#}"),
                    "clipboard sync: the device's files could not be downloaded"
                );
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.pending_files = None,
        }
    }

    /// Polls the PC's clipboard for a new copy and returns 0, 1, or 2 frames (a compound
    /// text+image copy emits `[KIND_TEXT, KIND_PNG|KIND_REF]` sharing one non-zero token).
    fn poll_frames(&mut self) -> Result<Vec<Frame>> {
        let sequence = self.clipboard.sequence();
        if sequence == self.seen {
            return Ok(Vec::new());
        }
        if !self.allowed.read {
            self.seen = sequence;
            self.last = None;
            bail!(Unread);
        }
        let now = Instant::now();
        let token = self.next_token(sequence);

        // 1. OS clipboard files (`CF_HDROP`), when permitted.
        if self.allowed.files_read {
            let files = self.clipboard.read_files()?;
            if !files.is_empty() {
                self.seen = sequence;
                let (offer, offer_paths) = CLIPBOARD_BLOBS.collect_host_offer(&files)?;
                let hash = content_hash_file_offer(&offer);
                let same_last = matches!(
                    self.last.as_ref(),
                    Some(Item::Files(prev)) if content_hash_file_offer(prev) == hash
                );
                if self.recent_hashes.contains(hash, now) || same_last {
                    return Ok(Vec::new());
                }
                CLIPBOARD_BLOBS.store_host_offer(&self.device_uuid, &offer, offer_paths);
                self.last = Some(Item::Files(offer.clone()));
                let json = offer.encode_json().unwrap_or_default().into_bytes();
                let frame = if json.len() <= INLINE_THRESHOLD_BYTES {
                    Frame {
                        kind: KIND_FILES,
                        token,
                        payload: json,
                    }
                } else {
                    let blob = CLIPBOARD_BLOBS.insert_blob(
                        &self.device_uuid,
                        MIME_FILE_OFFER,
                        json,
                        1024 * 1024,
                    )?;
                    Frame {
                        kind: KIND_REF,
                        token,
                        payload: blob.encode_json().unwrap_or_default().into_bytes(),
                    }
                };
                return Ok(vec![frame]);
            }
        }

        // 2. Read text and (if enabled) image.
        let text = self.clipboard.read()?;
        let png = if let Some(max) = self.allowed.png {
            match self.clipboard.read_png(max) {
                Ok(png) => png,
                Err(e) if e.downcast_ref().is_some_and(ImageError::too_large) => {
                    if text.is_empty() {
                        self.seen = sequence;
                        self.last = None;
                        bail!(Large(max));
                    }
                    None
                }
                Err(e) if e.downcast_ref::<ImageError>().is_some() => {
                    // Deterministic unsupported/malformed clipboard bitmap: advance `seen`
                    // so the 250 ms poll loop does not spin re-decoding the same broken image.
                    if text.is_empty() {
                        self.seen = sequence;
                        self.last = None;
                        return Err(e);
                    }
                    None
                }
                Err(e) if text.is_empty() => return Err(e),
                Err(_) => None,
            }
        } else {
            None
        };

        let mut frames = Vec::new();
        match (!text.is_empty(), png) {
            (true, Some(png)) if text.len() <= MAX_PAYLOAD_BYTES => {
                let th = content_hash_text(&text);
                let ph = png_content_hash(&png);
                self.seen = sequence;
                let item = Item::TextAndPng {
                    text: text.clone(),
                    png: png.clone(),
                };
                if (self.recent_hashes.contains(th, now) && self.recent_hashes.contains(ph, now))
                    || self.last.as_ref() == Some(&item)
                {
                    return Ok(Vec::new());
                }
                self.last = Some(item);
                // Token-grouped compound burst: inline text first, image second.
                frames.push(Frame {
                    kind: KIND_TEXT,
                    token,
                    payload: text.into_bytes(),
                });
                frames.push(self.encode_png_frame(token, png)?);
            }
            (true, _) => {
                if text.len() > MAX_PAYLOAD_BYTES {
                    self.seen = sequence;
                    self.last = None;
                    bail!(Large(text.len()));
                }
                let th = content_hash_text(&text);
                self.seen = sequence;
                let item = Item::Text(text.clone());
                if self.recent_hashes.contains(th, now) || self.last.as_ref() == Some(&item) {
                    return Ok(Vec::new());
                }
                self.last = Some(item);
                frames.push(Frame {
                    kind: KIND_TEXT,
                    token,
                    payload: text.into_bytes(),
                });
            }
            (false, Some(png)) => {
                let ph = png_content_hash(&png);
                self.seen = sequence;
                let item = Item::Png(png.clone());
                if self.recent_hashes.contains(ph, now) || self.last.as_ref() == Some(&item) {
                    return Ok(Vec::new());
                }
                self.last = Some(item);
                frames.push(self.encode_png_frame(token, png)?);
            }
            (false, None) => {
                self.seen = sequence;
                self.last = None;
            }
        }
        Ok(frames)
    }

    #[cfg(test)]
    fn poll(&mut self) -> Result<Option<Frame>> {
        Ok(self.poll_frames()?.into_iter().next())
    }

    fn encode_png_frame(&self, token: u32, png: Vec<u8>) -> Result<Frame> {
        if png.len() <= INLINE_THRESHOLD_BYTES {
            return Ok(Frame {
                kind: KIND_PNG,
                token,
                payload: png,
            });
        }
        let max = self.allowed.png.unwrap_or(MAX_BLOB_BYTES);
        let blob = CLIPBOARD_BLOBS.insert_blob(&self.device_uuid, MIME_PNG, png, max)?;
        Ok(Frame {
            kind: KIND_REF,
            token,
            payload: blob.encode_json().unwrap_or_default().into_bytes(),
        })
    }
}

/// How long one file offer may take to arrive before it is dropped: at a drip
/// rate a large offer would otherwise tie its thread up for hours.
const MAX_MATERIALIZE_AGE: Duration = Duration::from_secs(300);

/// Pulls all files in an inbound client [`FileOffer`] over `KIND_FILE_CHUNK_REQ` +
/// `POST /api/v1/file-transfer/chunk/{ticket}` into a private [`StagingGuard`] directory.
fn materialize_client_offer(
    device_uuid: &str,
    session_id: &str,
    offer: &FileOffer,
    outbox: &Outbox,
    wake: &UdpSocket,
) -> Result<(StagingGuard, Vec<PathBuf>)> {
    if !offer.validate() {
        bail!("invalid clipboard file offer");
    }
    let guard = StagingGuard::create(session_id, &offer.id)?;
    let started = Instant::now();
    for (idx, entry) in offer.files.iter().enumerate() {
        let dest = guard.safe_join(&entry.path)?;
        let rel = dest
            .strip_prefix(guard.root())
            .map_err(|_| anyhow::anyhow!("clipboard staging path escaped root"))?;
        if entry.dir {
            guard.ensure_subdir(rel)?;
            continue;
        }
        if let Some(parent) = rel.parent()
            && !parent.as_os_str().is_empty()
        {
            guard.ensure_subdir(parent)?;
        }
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&dest)?;
        let mut offset: u64 = 0;
        while offset < entry.size {
            if started.elapsed() > MAX_MATERIALIZE_AGE {
                bail!("clipboard file download is taking too long; dropped");
            }
            let remaining = entry.size - offset;
            let req_len = remaining.min(DEFAULT_FILE_CHUNK_BYTES as u64) as usize;
            let (ticket, rx) = CLIPBOARD_BLOBS.register_chunk_ticket(device_uuid, req_len);
            let req = FileChunkRequest {
                ticket,
                id: offer.id.clone(),
                index: idx as u32,
                offset,
                length: req_len as u32,
            };
            let payload = req
                .encode_json()
                .ok_or_else(|| anyhow::anyhow!("failed to encode file chunk request"))?
                .into_bytes();
            outbox.put(Frame {
                kind: KIND_FILE_CHUNK_REQ,
                token: 0,
                payload,
            });
            let _ = wake.send(&[1]);
            // 30 s base + time at 64 KiB/s for this chunk, matching Foundation Sunshine #1385.
            let timeout = Duration::from_secs(30 + (req_len as u64).div_ceil(65_536));
            let chunk = rx
                .recv_timeout(timeout)
                .map_err(|_| anyhow::anyhow!("timed out waiting for clipboard file chunk"))?
                .map_err(|err| anyhow::anyhow!("client file chunk error: {err}"))?;
            if chunk.len() != req_len {
                bail!(
                    "clipboard file chunk length mismatch: expected {req_len}, got {}",
                    chunk.len()
                );
            }
            file.write_all(&chunk)?;
            offset += chunk.len() as u64;
        }
    }
    let top_paths = guard.top_level_paths(offer)?;
    Ok((guard, top_paths))
}

/// A copy too large for one frame: over this many bytes.
#[derive(Debug)]
struct Large(usize);
impl std::fmt::Display for Large {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the copy is over {} bytes", self.0)
    }
}
impl std::error::Error for Large {}

/// A copy on the PC kept back: the device lacks "Read the clipboard" here.
#[derive(Debug)]
struct Unread;
impl std::fmt::Display for Unread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the device may not read the clipboard here")
    }
}
impl std::error::Error for Unread {}

/// The worker: until the peer goes, puts the device's copies on the clipboard and notes the
/// PC's in `outbox`, waking the control loop.
fn run<C: Clipboard>(
    mut watch: Watch<C>,
    items: Arc<Inbox>,
    outbox: Arc<Outbox>,
    wake: Arc<UdpSocket>,
    client: &str,
    warnings: &Warnings,
) {
    // Failures are warned about once until the clipboard works again.
    let (mut write_failed, mut read_failed) = (false, false);
    loop {
        match items.take(POLL) {
            Ok(Some(item)) => match watch.write(item, Some(outbox.clone()), Some(wake.clone())) {
                Ok(()) => write_failed = false,
                Err(e) if !write_failed => {
                    write_failed = true;
                    tracing::warn!(client, error = %format!("{e:#}"), "clipboard sync: the device's copy was not put on the clipboard");
                }
                Err(_) => {}
            },
            Ok(None) => {}
            Err(Closed) => return,
        }
        watch.apply_materialized();
        match watch.poll_frames() {
            Ok(frames) => {
                if !frames.is_empty() {
                    read_failed = false;
                    for frame in frames {
                        outbox.put(frame);
                    }
                    let _ = wake.send(&[1]);
                }
                // A copy read cleanly again: the too-large and unreadable
                // warnings no longer hold, so they go and may be raised again.
                if watch.warned_large || watch.warned_unread {
                    watch.warned_large = false;
                    watch.warned_unread = false;
                    warnings.clear(WARNING);
                }
            }
            Err(e) if e.downcast_ref::<Large>().is_some() => {
                if !watch.warned_large {
                    watch.warned_large = true;
                    tracing::warn!(client, error = %e, "clipboard sync: the PC's copy is too large to send; use the device's clipboard button");
                    warnings.set(
                        WARNING,
                        format!("A copy on this PC did not reach the device: {e}. Larger ones go by the device's clipboard button."),
                    );
                }
            }
            Err(e) if e.downcast_ref::<Unread>().is_some() => {
                if !watch.warned_unread {
                    watch.warned_unread = true;
                    tracing::warn!(
                        client,
                        "clipboard sync refused: a copy on this PC was not sent: {e}"
                    );
                    warnings.set(
                        WARNING,
                        "This PC's copies do not reach the device: it lacks the permission to read the clipboard here.",
                    );
                }
            }
            Err(e) if !read_failed => {
                read_failed = true;
                tracing::warn!(client, error = %format!("{e:#}"), "clipboard sync: the PC's clipboard could not be read");
            }
            Err(_) => {}
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod tests;
