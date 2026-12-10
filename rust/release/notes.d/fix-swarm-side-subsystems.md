# Side subsystems reliability
- **Synced profiles are not silently deleted under a newer edit.** If a profile was changed on the host while its deletion was queued offline, Nightjar now surfaces a conflict instead of deleting the newer version without asking.
- **Unreadable synced-profile data is backed up, not overwritten.** If `hub-sync.json` cannot be read, it is kept as a `.bad-…` backup before starting fresh; if it cannot even be backed up, profile changes are refused (with a visible warning) rather than overwriting a file that may still be readable.
- **Clipboard file sync no longer stalls behind a slow file copy.** A file offer arriving chunk by chunk on its own thread, so text and image copies keep flowing; an offer that takes too long is dropped with a warning, and leftover staged files from stopped hosts are cleaned up.
- **Forwarded USB devices time out when silent and are paced when flooding.** A relay with no traffic in either direction for ten minutes is closed instead of holding the hub port to the end of the session.
- **Emulator motion (DSU) answers are rate-limited per source,** and touch contacts never reuse the id of a contact still held.
- **Incomplete uploads left in shared folders are cleaned up** after a day, instead of staying hidden forever.
