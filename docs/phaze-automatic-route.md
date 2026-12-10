# Phaze automatic connection route

Network / Connection route now uses the same three shared Rust labels as Parsec:
Automatic (direct or TURN), Direct only (STUN / LAN / VPN), and Force TURN relay.
The saved `stun_only` and `force_relay` flags keep their existing meanings.
Conflicting flags retain Force TURN's fail-closed validation; they cannot permit
a direct connection.
The old Phaze default entry becomes a real Automatic mode; explicit direct-only
and forced-relay settings keep their meaning.

Automatic first uses the existing direct UDP connection attempt. If initial
candidate probing finds no usable numeric endpoint or expires without an
authenticated STUN response, or encounters a probing socket I/O failure, it ends
that attempt and starts a fresh Phaze
signaling attempt over configured TURN. Credentials are resolved only at that
point, from the same settings snapshot. Configure a custom TURN provider or
Cloudflare for fallback; Automatic cannot invent an unconfigured relay.
If fallback also fails, the error preserves both the direct-probe diagnostics
and the relay/provisioning failure, including when TURN is not configured.

Only typed candidate-reachability failures permit this transition. Signaling
rejections, certificate errors, DTLS errors and failures of an established
session (including reliable-command ACK timeouts) terminate the attempt.
Cancellation drops the active attempt; no background fallback worker is added.
Existing probe timers, TURN allocation ordering, TLS roots and session/media/
input behavior are retained. The transport remains Phaze throughout: this is
initial carrier fallback, not an ICE implementation or a fallback to Parsec.
The direct probe currently expires after 15 seconds, so blocked direct paths
can take that long before TURN provisioning starts.

All three clients use the same Rust route controller and relay provisioning
service. Windows and Linux expose the choices in Network settings, with the
same wording and enabled TURN controls in Automatic mode. Android TV uses its
existing provisioned network configuration: provider `direct` is direct-only;
custom/Cloudflare with `force_relay=false` permits automatic fallback, and
`force_relay=true` remains relay-only. Android provisioning stays local-only.
WebRTC and lowlat route selection are unchanged.

The route remains Unknown until the selected carrier completes peer DTLS
authentication. A TURN allocation alone does not establish a working session.
`automatic_turn_fallback` appears as a connection stage during fallback.

## Validation

Synthetic tests cover route ordering, explicit modes, non-retryable failures,
one-shot fallback, lazy credential resolution, shared adapter entry points,
route evidence and real loopback candidate timeout classification. No live
account or production relay credentials are used by these tests.

For live testing:

1. Configure working TURN credentials; select Automatic and connect on a network
   where direct UDP works. Confirm the authenticated route is Direct.
2. With the same settings, use a test network where the direct host path is
   unavailable but the configured TURN service is reachable. Expect the initial
   probe to expire, then TURN to connect; confirm its authenticated route.
3. Select Direct only on that network: the connection must fail without TURN
   allocation. Select Force TURN: it must start on TURN without a direct probe.
4. Cancel during direct probing and during fallback; neither may reconnect in
   the background. Authentication failures and an established-session failure
   must not silently restart on another route.

Live multi-platform validation is still required; isolated tests do not prove
reachability on a particular router or restricted network.
