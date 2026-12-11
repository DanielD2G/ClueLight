# Measured wired FEC and AMD stall handling

- **Less error correction on a measured wired link.** When a client reports a wired link and no explicit error-correction share is set, ordinary frames now start at 10 % error correction instead of the configured 20 %, while recovery frames keep the configured share. Clients that report no link, wireless clients, PyroWave and an explicitly set share keep the configured percentage on every frame.
- **AMD streams no longer block when the encoder queue stalls.** On AMD (AMF), a non-IDR frame that cannot be submitted while the encoder queue is stalled is shed instead of blocking behind it, so the pictures after it keep flowing; if the stall persists for two seconds with no frame accepted, the encoder is rebuilt as before.
