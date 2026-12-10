# Host audio and input fixes
- **Audio device changes are tracked even if route upkeep fails to start**, instead of capturing the first device forever.
- **Windows Mouse Keys are turned back off after a host crash**, restoring the settings from before the stream's cursor fallback.
- **Holding a second key no longer stops the first key's repeat** when the second is released.
- **Dropped capture backlogs no longer click**, and audio a stall left behind is sent at packet pace instead of in one burst.
- **Stream DVR warns when clips would be silent** on PCM or Dolby passthrough streams.
