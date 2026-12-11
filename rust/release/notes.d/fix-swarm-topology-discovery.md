# Topology discovery and roaming

- **Discovery advertises your LAN address.** mDNS no longer publishes overlay addresses (Tailscale, WireGuard, PPP, Docker bridges), so clients on your network find this PC at its Ethernet/Wi-Fi address; a PC with no physical adapter still advertises as before.
- **PPPoE networks are searched for a router again.** A PPPoE adapter holding the default route now counts as an uplink, and its gateway-less default route is kept as a candidate.
- **Hosts can listen on IPv6 only.** A hand-edited `address_family = ipv6` now binds IPv6 only instead of silently listening on IPv4.
