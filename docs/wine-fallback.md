# Windows-native behavior and Wine fallback

This is Windows-client compatibility under Wine/CrossOver, not a native macOS
port. The compatibility path requires the Wine export in the process's ntdll.
An absent/unknown export keeps native Windows behavior. Detection is shared Rust
source used by the Winsock adapter and video backend and is cached per module.
There is no environment switch that can accidentally enable it on native Windows.

Native Windows keeps:
- Mandatory packet-info, PMTU, TTL and UDP reset options; errors still propagate.
- Original ordered IPv4/IPv6 TTL calls, requiring both to succeed.
- UDP segmentation offload enabled by default with the existing error fallback.
- NV12 for 8-bit Media Foundation and P010 for 10-bit; missing NV12 never selects
  YUY2. End-of-type enumeration retains the original error/stage.
- Rejection of YUY2 processor textures, preserving the original native formats.

Detected Wine may omit only explicitly unsupported socket options. Other errors
remain errors. Supported TTL families are fixed at initial setup and all later
probe/restoration calls on those families are strict. Unsupported IPv4 TTL
handling does not prove that short-TTL IPv4 probes are enforced under Wine.

Only Wine's 8-bit decoder may try YUY2 after NV12 is unavailable. P010 is never
downgraded to YUY2. The existing GPU VideoProcessor pass converts YUY2; this is
GPU-resident processing, not the application's Zero copy mode. Decoder-surface
diagnostics now report actual 4:2:0/4:2:2/4:4:4 chroma and 8/10-bit depth, with
unknown formats left unknown. No CPU readback or decoded-frame copy is added.

Synthetic regressions cover native option errors, Wine-only unsupported errors,
TTL-family setup and later failures, native/Wine output candidates, enumeration
end policy, accepted processor formats and surface-format diagnostics. Existing
native socket/media tests and CI builds remain required. Live CrossOver testing
of this exact source build and native Windows user validation remain separate
from compilation and synthetic tests. The original contributor's live report
used equivalent binary patches; it is not proof of every path in this revision.

The new-code Sonar threshold remains 80%. Fork PR workflows cannot access the
repository SONAR_TOKEN; rerunning them as a maintainer does not grant that token.
No secret scope, workflow permission, warning or required check is weakened here.
