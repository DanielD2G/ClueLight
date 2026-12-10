# Protocol fixes: party audio opt-in and link notices
- **Couch Party Audio now requires the device to ask for it.** A device that did not opt in when its stream started can no longer join party voice by sending packets the host never offered it.
- **Link notices match what the host offers.** The host accepts a bitrate link-notice subscription only when it offered one in the stream handshake (a bitrate controller is on).
- **Protocol version checks are stricter on both sides.** Messages are read only at the version the receiver parses, and a newer feature version asks for a host update instead of failing silently; no user-visible change with current hosts and clients.
