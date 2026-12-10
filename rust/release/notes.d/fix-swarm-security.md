# Host security fixes
- **WebRTC pairing no longer sends a device's secret over the unencrypted LAN WebSocket.** Pairing from another device over plain `ws://` is refused; pair over HTTPS instead (the `/play` page). Pairing from this PC itself over loopback is unchanged.
- **Legacy Moonlight pairing can only start from the local network.** The old PIN handshake let anyone who captured it from the internet work out the 4-digit PIN offline, so an internet peer can no longer start one. Stock LAN pairing and Nightjar's paired (SPAKE2) pairing are unchanged.
- **API tokens can no longer enroll devices.** Asking for a pairing PIN, a one-time PIN or a pairing QR code now needs a signed-in console session, so a leaked automation token cannot add a paired device.
- **Console sign-in and first-password setup now fail closed without the CSRF cookie.** A sign-in or first-password request carrying no anonymous CSRF cookie is refused instead of slipping through.
- **Sign-in no longer answers faster for a wrong username.** A wrong username now costs the same password-derivation work as a wrong password, so timing reveals nothing.
