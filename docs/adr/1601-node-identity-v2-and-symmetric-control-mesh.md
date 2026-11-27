# ADR 1601 — Node Identity v2 and symmetric control mesh

Status: Accepted

Date: 2026-11-24

## Identity and enrollment

Each installation generates a random NodeId and one P-256 signing key. Its
operational leaf has digitalSignature usage, clientAuth and serverAuth EKUs and
DNS SAN `node-<canonical-uuid>.capyio.local`. A one-time local CA signs this leaf.
Only the public issuer survives initialization. Windows atomically publishes the
current-user DPAPI-protected identity under LocalAppData. A damaged identity
fails closed. Android creates the operational key in AndroidKeyStore under an
installation-specific v2 alias and checks KeyInfo for secure hardware. A JNI
SigningKey supplies its SPKI for key matching and calls SHA256withECDSA once
per TLS signature on the attached handshake worker. The no-backup directory
contains the public chain, revision-checked directory and public prepare journal.
The legacy CPI store cannot admit connections to the mesh.

Enrollment v4 binds both public hellos, fresh nonces, roles and certificates
to the PIN/SPAKE2 transcript, then proves possession by mTLS. After both users
approve, stage public peer metadata and issuer DER. Compare the expected store
revision under an OS file lock before atomic publication. A changed pin requires
explicit re-pairing. Schema 1 requires the local `reset_v2_pairing` action.
The Windows CLI exposes the same action as `capyio-desktop --reset-v2-pairing`.
The separate namespace preserves old files for recovery and imports no trust.

## Trust and control

Directory schema 2 binds the local owner and monotonic revision to at most 64
peer records. Each records node_id, display_name, leaf_sha256, issuer_ref,
paired_at_ms, state, trusted_personal (default false) and policy_revision.
Issuer references address public DER by SHA-256. Rebuild active_by_leaf from
validated records and reject duplicate IDs or fingerprints, including tombstones.
Personal trust is local policy and does not itself grant a Route or capture.

MultiPeerControlServer listens once per Node. TLS 1.3 requires CertificateVerify,
role-appropriate WebPKI validation under the resolved peer's pinned issuer,
exact leaf pin and Node DNS SAN. The outbound client expects a specific Node.
Use capyio-control/2, disable resumption and early data, bound concurrent
handshakes to eight and enforce a five-second absolute admission deadline.
An authenticated bind checks both Nodes and process incarnations. Only native
Session owners can access the negotiated TLS exporter.

Compare UUID bytes in network order. The lower Node selects one authenticated
candidate, preferring its own dial during a 150 ms race. Select, Selected and
Commit precede Runtime admission. A late duplicate closes its own socket.
Only the committed Session ends its Routes. A lost winning socket requires a
fresh Session in this slice. Bearer migration and continuity proofs belong to M1.2.

## Native ownership and dependencies

The ordinary-user Windows node-host owns discovery, the listener, per-peer
reconnect and manual-disconnect suppression without an open WebView. Both
Windows and Android peers use the same handshake. Automatic connection never
opens microphone or camera. On Android, AudioNodeService owns one accept and
discovery pump. An independent worker services each committed peer. The
WebView observes these workers and can request a peer-specific dial or pause.
Reuse the locked JNI crate and rustls for the platform signature
callback. Exporting a PKCS#8 operational key would defeat Keystore isolation.

Reuse the repository's locked rustls, ring and rcgen for WebPKI validation,
P-256 signing and one-time issuance under the review in ADR 1506. The alternative
of a shared CA or per-pair identity would expand trust or create multiple pins
for one Node. No external PKI service is required.

Use the already locked socket2 0.6.5 (MIT OR Apache-2.0, maintained by the
socket2 project) for per-interface multicast egress. The standard UdpSocket
API can join interfaces but cannot select the IPv4 multicast send interface.
