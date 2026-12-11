# Pairing a device from this PC (for agents)

A ClueLight host serves `\\.\pipe\ClueLight.Pairing` (`rust/host/stream/src/cluelight_pairing.rs`), and `cluelightctl.exe` (`cluelight/ui/cluelightctl`, CI artifact `cluelightctl`) enters a device's PIN through it. It needs no console password. It works only on this PC: the pipe refuses remote clients, its access list denies network logons and admits SYSTEM, Administrators and users signed in at the PC, and each caller is checked again when it connects. Every use is logged with the device's name in the host log.

1. Start pairing on the device: in Clue, add or select the PC; Clue shows a four-digit PIN and waits.
2. Read the PIN. On the shared test tablet (adb serial `HA2PLGSY`; take `tablet.lock` in the notes folder first):
   - `adb -s HA2PLGSY exec-out screencap -p > pin.png`, then look at the picture; or
   - `adb -s HA2PLGSY shell uiautomator dump /sdcard/pin.xml` and `adb -s HA2PLGSY shell cat /sdcard/pin.xml`, then find the four digits in the dialog's text.
3. On the PC:

   ```powershell
   cluelightctl.exe pin 1234 --name "Test tablet"
   ```

   - `--name` names the paired device (default: the name it asked with).
   - `--device <name>` picks the waiting device by the name it asked with, when several wait.
   - `--access play|view|all` sets what it may do. The default is `play` (Rubylight's "Play games"); use `all` only when a test needs everything.

   Exit codes: `0` the PIN was sent, `1` the host refused it (the message says why: no device waiting, several waiting, bad PIN format), `2` usage, `3` no ClueLight host is running on this PC.
4. The device finishes pairing. The host cannot check a PIN beforehand, because the device made it up. A wrong PIN fails the handshake, and the device asks again.

The pipe exists only while a host built from this branch runs. The stock Rubylight installed on this PC does not serve it, so `cluelightctl` answers with exit code `3` there.
