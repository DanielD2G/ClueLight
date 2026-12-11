# Host latency tuning

- **Capture and encode threads keep their MMCSS boost.** The stream's encode-loop thread and the capture helper now run at the MMCSS input priority instead of the lower priority left after the boost is cancelled, so latency-critical threads keep the priority the host's other latency threads already had.
- **The first frame after a still desktop appears sooner.** Capture backends with no frame signal, Desktop Duplication included, now poll every 1 ms while idle instead of backing off to 10 ms, so a new frame after a static screen waits at most 1 ms for the next poll.
- **Congestion control stays opt-in.** Packet-level congestion control from client arrival feedback remains off by default and applies control only when Adaptive bitrate is set to react to network delay (the measure-only shadow mode for its A/B applies nothing); it is not enabled by default while that A/B measurement is still pending.
