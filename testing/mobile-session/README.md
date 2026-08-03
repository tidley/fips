# Delayed-Advert Mobile Session E2E

This local E2E check reproduces the production ordering that previously failed:
the initiator starts `connect` before the responder calls `start_accept`.

It starts an isolated local strfry Nostr relay and a host-networked local STUN
server from the already-built `nat-relay:latest` and `nat-stun:latest` images,
with no public relay or STUN dependency. Both FIPS peers are real
`FipsMobileQuicSession` instances on the host. The STUN server observes the
loopback source address, so direct loopback UDP traversal is possible.

Run from the repository root:

```bash
testing/mobile-session/delayed-advert-e2e.sh
```

The harness waits one second after the caller starts before it publishes the
responder advert. It fails within 15 seconds for each bounded operation. On
success it proves:

- Nostr advert discovery after the initiator starts.
- `start_accept`, direct traversal, identity-verified persistent QUIC setup.
- One bidirectional, length-delimited persistent stream.
- Negotiated QUIC datagrams and exact bounded datagrams in both directions.

Options pass through to the example:

```bash
testing/mobile-session/delayed-advert-e2e.sh \
  --advert-delay-ms 2000 --timeout-seconds 20
```

The default relay and STUN images are intentionally local-only. If either is
not present, the script exits with setup guidance instead of pulling an
external image. Set `FIPS_LOCAL_RELAY_IMAGE` or `FIPS_LOCAL_STUN_IMAGE` to use
another compatible locally built image.

This is a single-host integration check. It exercises Nostr discovery and real
FIPS UDP/QUIC transport, but it does not test internet NAT traversal, public
relay behavior, or a deployed phone application.
