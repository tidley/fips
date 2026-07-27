# FIPS QUIC Streams

The persistent QUIC API carries application frames after Nostr/STUN traversal
has produced an `EstablishedTraversal`. It is intended for long-lived relay
connections where one QUIC stream carries many independent messages.

## Identity And Traversal

`connect_persistent()` and `accept_persistent()` consume the UDP socket from
the traversal handoff. The socket is not rebound, which preserves the NAT
mapping established by the punch process.

Both sides use the existing FIPS QUIC certificate verifier. The peer
certificate must contain an npub binding that matches
`EstablishedTraversal.peer_npub`; the binding signs the certificate public
key with that npub. No WebPKI trust root is used.

## Frames

Each `FipsQuicStream` frame is:

```text
+-------------------------+--------------------+
| length: u32 big-endian  | payload: length B  |
+-------------------------+--------------------+
```

`send_frame()` and `recv_frame()` preserve one payload per call. The frame
length is checked against `FipsQuicOptions.max_stream_bytes` before sending
or allocating an inbound payload. This makes the API suitable for relay
frames without relying on QUIC stream chunk boundaries.

## Lifecycle

Create or accept a `FipsQuicConnection`, then call `open_bi()` or
`accept_bi()` to get a framed stream. The connection can open or accept more
than one bidirectional stream during its lifetime. Dropping the connection
closes its endpoint and associated streams.
