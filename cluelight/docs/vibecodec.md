# Experimental VibeCodec video

Build ClueLight as described in [the fork build notes](README.md). Stage the adapter under `vibecodec\` beside `butterpollo.exe`. The encoder logs `VBC2 encoder active` when it opens. The first implementation retains the standard AV1 encoder for session setup, admission and pacing. The video worker submits the captured image to VBC2 in place of the AV1 encode call. This still requires a working AV1 encoder and consumes resources for its session. Do not use frame interpolation, recording, streaming to guests or mode changes with this test.

Use [VibeCodec at a51f336](https://github.com/DanielD2G/VibeCodec/tree/a51f3365c08cbcfc114ef44773e77a017fdbf722) and the `codex/vibecodec-support` branches of Clue and the host. The Windows adapter is built in the ClueHost checkout and works with either host. Keep Clue, ClueHost, ClueLight and VibeCodec in sibling directories.

Run these commands in PowerShell from the directory containing the checkouts. Use the regular build prerequisites for the host and Clue, plus MSYS2 UCRT64 at `C:\msys64`, GCC with C++20 support, Ninja, CMake, Python 3.10+ and a Vulkan-capable RTX.

```powershell
git clone https://github.com/DanielD2G/VibeCodec.git
git -C VibeCodec checkout --detach a51f3365c08cbcfc114ef44773e77a017fdbf722
.\ClueHost\tools\clue\vibecodec\build.ps1 -Codec .\VibeCodec
.\Clue\ClueClient\tools\build-vbc2.ps1 -Codec .\VibeCodec
adb install -r .\Clue\ClueClient\app\build\outputs\apk\debug\app-debug.apk
```

The Windows script runs a 165-frame D3D11 capture-texture test with a forced refresh and an independent NV12 decoder. Place the complete `ClueHost\build\vibecodec` directory (DLL and shaders) next to the test host executable **before** startup. Treat the directory as executable code. Use a trusted build and the same permissions as the host installation. No service changes are required by the scripts.

## First paired stream

1. Use one test host at a time. Keep the usual host stopped while testing a host that shares its ports or drivers. Enable AV1 support on the RTX. Use SDR capture and disable HDR on the Windows display.
2. Open **Clue (VBC2)** on the Legion Tab TB323FU with Android 13 or newer. Pair the separate debug app with the test host. Allow the desired refresh rate for this package in the tablet's display settings.
3. In **Settings → Stream → Video codec**, choose **VibeCodec (VBC2)**. Set resolution, FPS and bitrate as usual. Clue respects per-game overrides. Start with Desktop and reconnect to change profiles.
4. Confirm **VibeCodec (VBC2) active** after the first frame. The frame meter identifies VBC2 and the ClueVBC2 log shows the negotiated profile. Check audio, controls, recovery after packet loss and disconnect.
5. Choose **Automatic** or a different codec to return to ordinary streaming. Changing the bitrate alone keeps VBC2 selected. A missing or outdated adapter stops launch until the user chooses another codec or restores the matching host.

## Profile limits

Use 8-bit SDR, even dimensions starting at 320 × 180, up to 4096 pixels per axis and 8192 tiles of 32 × 32. The allowed range is 24–240 FPS and 10–300 Mbps, subject to a resolution-dependent minimum. At 3040 × 1904 and 165 FPS the minimum is 83 Mbps on the whole-Mbps slider. That floor only ensures recovery fits. For more detail per pixel try 2560 × 1600 at 120 FPS and 300 Mbps. Actual device throughput requires a paired test.

## Wire contract and limits

A paired host with the matching adapter advertises `ClueVbc2Version=3` alongside AV1 Main8. The opt-in debug client requests `a=x-clue-vbc2:3` in RTSP ANNOUNCE. Both sides reject mismatched profiles and previous versions. The existing AV1 packetizer transports opaque VBF3 records with the negotiated FEC and encryption. An independent picture resets the reference after loss. A stock AV1 request still receives AV1.

The [streaming specification](https://github.com/DanielD2G/VibeCodec/blob/a51f3365c08cbcfc114ef44773e77a017fdbf722/STREAM.md) documents the rate model and offline checks. Actual network overhead, retransmissions and real-time performance need verification. Use native 8-bit BGRA/RGBA capture. A separately composited hardware pointer may be absent. Standalone TCP measurements cover a different path.
