# Experimental VibeCodec video

Build ClueLight as described in [the fork build notes](README.md). Stage the adapter under `vibecodec\` beside `butterpollo.exe`. The encoder logs `VBC2 encoder active` when it opens. The first implementation retains the standard AV1 encoder for session setup, admission and pacing. The video worker submits the captured image to VBC2 in place of the AV1 encode call. This still requires a working AV1 encoder and consumes resources for its session. Do not use frame interpolation, recording, streaming to guests or mode changes with this test.

Use [VibeCodec at 53811f6](https://github.com/DanielD2G/VibeCodec/tree/53811f6ab9ff65efeb6e22edb2b2c3591127190c) and the `codex/vibecodec-support` branches of Clue and the host. The Windows adapter is built in the ClueHost checkout and works with either host. Keep Clue, ClueHost, ClueLight and VibeCodec in sibling directories.

Run these commands in PowerShell from the directory containing the checkouts. Use the regular build prerequisites for the host and Clue, plus MSYS2 UCRT64 at `C:\msys64`, GCC with C++20 support, Ninja, CMake, Python 3.10+ and a Vulkan-capable RTX.

```powershell
git clone https://github.com/DanielD2G/VibeCodec.git
git -C VibeCodec checkout --detach 53811f6ab9ff65efeb6e22edb2b2c3591127190c
.\ClueHost\tools\clue\vibecodec\build.ps1 -Codec .\VibeCodec
.\Clue\ClueClient\tools\build-vbc2.ps1 -Codec .\VibeCodec
adb install -r .\Clue\ClueClient\app\build\outputs\apk\debug\app-debug.apk
```

The Windows script runs a 165-frame D3D11 capture-texture test with a forced refresh and an independent NV12 decoder. Place the complete `ClueHost\build\vibecodec` directory (DLL and shaders) next to the test host executable **before** startup. Treat the directory as executable code. Use a trusted build and the same permissions as the host installation. No service changes are required by the scripts.

## First paired stream

1. Use one test host at a time. Keep the usual host stopped while testing a host that shares its ports or drivers. Enable AV1 support on the RTX. Use SDR capture and disable HDR on the Windows display.
2. Open **Clue (VBC2)** on the Legion Tab TB323FU with Android 13 or newer. Pair the separate debug app with the test host. Allow 165 Hz for this package in the tablet's display settings.
3. Select 3040 × 1904, 165 fps, 300 Mbps and SDR. Avoid frame-rate caps, resolution overrides, HDR, 4:4:4, automatic FEC and live profile changes. Start with Desktop. The per-game bitrate menu in this build also offers 300 Mbps.
4. Check `adb logcat -s ClueVBC2` for `First paired VBC2 frame presented`. The host log must also identify VBC2. AV1 in a generic overlay only describes the packet framing. Check picture updates, controller input, audio, recovery after loss and disconnect.
5. Reconnect at 150 Mbps to exercise the normal path. Removing the adapter folder while the test host is stopped and restarting also disables VBC2. The usual Clue app keeps its own settings and pairing.

## Wire contract and limits

A paired host with the adapter advertises `ClueVbc2Version=1` alongside its AV1 Main8 transport capability. Only the matching debug client requests `a=x-clue-vbc2:1` in RTSP ANNOUNCE. Version 1 uses the existing whole-picture AV1 packetizer for its exact lengths, frame types, FEC, and negotiated encryption. The payload is a complete VBC2 record. An independent palette or intra record resets the reference after loss. A stock AV1 request still receives AV1.

The codec uses a fixed 300 Mbps link model. Real RTP overhead, retransmissions and dynamic rate changes have not been validated against that model. Native 8-bit BGRA/RGBA captures are supported. A separately composited hardware pointer may be absent. The single-buffer renderer can tear. This is a paired streaming experiment. Timing from the separate TCP benchmark does not measure this path.
