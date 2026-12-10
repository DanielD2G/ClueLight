# Display and HDR fixes
- **WebRTC HDR streams no longer end on a brief HDR blink.** A momentary SDR frame during a display mode switch is held back for the same two-second grace GameStream already had; only HDR left off for good ends the stream.
- **HDR returns are steadier.** After falling back to SDR, HDR now has to stay on for a second before the stream switches back, so a flickering display mode no longer rebuilds the encoder back and forth.
- **High-refresh display checks read the right EDID numbers.** The console's refresh check now reads the minimum and maximum vertical rates from the correct EDID bytes, including the +255 Hz offset flag, and walks CTA extension blocks properly.
- **Displays that never come back no longer block recovery forever.** Journal entries for a display absent from every available target expire after thirty days (Rubylight virtual displays expire at once, since they leave with their host), with the expired entries kept aside for inspection instead of deleted.
- **Virtual display scaling is journalled.** The scale a stream sets on a virtual display is recorded before and after it lands, and a virtual display with no configured scale is reset to Windows' recommended scale when it is created.
- **Unsupported Windows versions say so plainly.** On Windows before 23H2 the virtual display status now names the unsupported build instead of suggesting a driver repair that cannot work there.
- **Cloned displays can be arranged.** Keeping a clone group together is accepted by display arrangement, and gaps Windows already had are no longer a reason to refuse an arrangement.
- **The display map shows true refresh rates.** Fractional rates such as 59.94 Hz are shown as reported instead of rounded whole hertz.
