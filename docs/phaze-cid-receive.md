# Established Phaze CID receive compatibility

EvoParseq previously rejected every datagram whose canonical source differed
from the initially selected peer before passing it to DTLS. A genuine protected
record with the negotiated Connection ID could therefore never reach the
existing AEAD/replay checks from another source.

Read-only inspection of maintainer-provided Phaze 0.14.8 clients found that the
established receive path demultiplexes by CID, calls DTLS decryption, then handles
CD02 application data or CD03 heartbeat. It does not compare the source tuple
before that connected-record decryption. References:

- Linux phzapp SHA-256
  `cf4c4310e9df6b21c48fb2135a1890cca63f8f5fe36c27eb531090097883a027`,
  connected receive path VA `0x923bb5`, decrypt `0x923c1f`, envelope `0x923c40`.
- Installed Windows phzapp.exe SHA-256
  `6f06fedd3afcf653994964dab8c6e24a78fbba98b9f5c2bdb48a3aca0ed18349`,
  connected receive path RVA `0x4b5594`, decrypt `0x4b560f`, envelope `0x4b562b`.

Only these interoperability observations are recorded. No vendor binary,
implementation or disassembly is included. See [research boundaries](INTEROPERABILITY.md).

[RFC 9146 section 6](https://www.rfc-editor.org/rfc/rfc9146.html#section-6)
requires valid authenticated CID records to reach the application even when they
do not change the sending address. The receive gate now also admits a complete
CID record matching this established association from another canonical source.
CID matching is demultiplexing, never authentication: existing purecrypto AEAD,
certificate pinning and replay checks remain mandatory. Handshake/STUN source
policy is retained. The selected sending address and direct/TURN carrier are not
changed; this is not full peer-address migration or a new fallback route.

Generated encrypted tests cover alternate-source close delivery through the
actual STUN/pinned-DTLS session loop while all sends remain on the selected
route, forged ciphertext, replay, wrong/missing CID and truncated framing.
Failure-only counters and receive ages distinguish carrier, source filtering,
framing and decrypted-message progress without logging addresses or credentials.
Missing ages remain null. Receive ages reuse the existing datagram arrival clock;
there are no extra per-record clock reads, queues or workers.

The reported two-minute interruptions are not yet attributed to a source change:
older logs did not measure that boundary. Live validation of the corrected build
is required. If it still stalls, `peer_receive_progress` distinguishes incoming
wire inactivity from filtering or lack of decrypted application progress without
claiming which cryptographic check rejected a record.
