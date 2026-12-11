# Topology rendezvous fixes

- **Internet play works on IPv6-only networks.** The rendezvous socket is now dual-stack where the host listens on IPv6, publishes the PC's own global IPv6 addresses alongside its STUN endpoints, and asks STUN servers over IPv6 where they have addresses, so a friend on an IPv6-only connection can find and punch back to the PC; hosts without IPv6 keep the IPv4 path exactly as before.
- **A host is reachable again through a VPN.** When every local-network address of a host keeps failing under an active VPN, the client now tries its internet addresses again instead of holding them back, and may use the internet-play fallback despite the VPN.
- **Wake relays can enroll over IPv6 and wake by unicast.** A relay on the PC's unique-local or link-local IPv6 network can enroll, and its wake packets now also go directly to the PC's network address (and over IPv6 multicast on its links) in addition to the subnet broadcasts.
- **Invites publish cleaner IPv6 addresses.** Invite links no longer offer Teredo, 6to4, documentation or tunnel-interface addresses, and TAP, Wintun, OpenVPN and Cloudflare WARP adapters are recognised as virtual when ranking local addresses.
- **Browser guests are not offered a VPN tunnel address.** The address offered for a browser stream on this PC is no longer picked from a tunnel or VPN interface by the internet probe.
