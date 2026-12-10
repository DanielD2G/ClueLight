# DVR and clips fixes
- **Clips quota counts recordings in progress.** Saving a clip while a recording runs now counts the recording's bytes written so far, so clips no longer push the folder past its quota.
- **Clip and recording settings apply honestly.** Changing the replay buffer length, its memory ceiling or the clips quota takes effect on the stream already running; the clips folder still changes with the next stream, and the status says so.
- **Cut-short recordings are reported as failed, not saved.** When a recording loses its last fragments to a full disk or quota, saving it now reports the failure (with the salvaged part kept) instead of claiming success.
- **Room-making double-checks the freed space.** If deleting older clips for room did not actually free their bytes, the save is refused instead of trusting the plan.
- **Recovered clips keep their game and time, and stray files are cleaned up.** Replay clips interrupted by a crash now recover under their game and time, and orphan clip files are swept when the replay buffer arms.
- **The clips quota shows what is being written.** The DVR status counts a running recording and a clip being written, not only finished clips.
- **Long clip writes no longer stall the stream or leak between streams.** Saving a clip no longer pauses the replay buffer's intake, and a slow final write at the end of a stream is bounded instead of holding up the next stream.
