use super::*;
use crate::{Delivery, MediaChannel, PreparedMedia, SessionKeys, StreamContext};
use capyio_core::{NodeId, RouteId, SessionId, StreamId};

// Hold the carrier queues explicitly so loss, backpressure and ACK burst boundaries
// are deterministic. The normal channel and authenticated records run on both ends.
struct Endpoint {
    plane: CapyDataPlane,
    media: MediaChannel,
    ingress: Arc<SyncSender<Packet>>,
}
impl Endpoint {
    fn new(keys: &mut SessionKeys, ctx: StreamContext, local: u64, remote: u64) -> Self {
        let plane = CapyDataPlane::new();
        let local = NonZeroU64::new(local).unwrap();
        let remote = NonZeroU64::new(remote).unwrap();
        let addr = "127.0.0.1:1".parse().unwrap();
        plane.shared.active.lock().unwrap().1 = Some(Candidate {
            id: local,
            bearer: Bearer::Lan,
            carrier: Carrier::Datagram,
            interface: 1,
            local: addr,
            remote: addr,
            connection: local,
        });
        let port = plane
            .register_media(local, Delivery::OrderedReliable)
            .unwrap();
        let ingress = port.owner.clone();
        let (tx, sender) = mpsc::channel();
        tx.send(keys.sender(Some(ctx), 1, remote).unwrap()).unwrap();
        let media = PreparedMedia {
            receiver: keys.receiver(Some(ctx), 1, local).unwrap(),
            sender,
            port,
            mode: Delivery::OrderedReliable,
            rotations: Default::default(),
            session_live: Arc::new(AtomicBool::new(true)),
        }
        .activate(Duration::ZERO)
        .unwrap();
        Self {
            plane,
            media,
            ingress,
        }
    }

    fn transfer_to(&self, peer: &Self) -> usize {
        let mut count = 0;
        for packet in self.plane.input.as_ref().unwrap().try_iter() {
            peer.ingress
                .try_send((Carrier::Datagram, packet.record))
                .unwrap();
            count += 1;
        }
        count
    }
}

#[test]
fn nonblocking_receive_services_the_window_and_preserves_record_order() {
    let (a, b, session) = (NodeId::new(), NodeId::new(), SessionId::new());
    let ctx = StreamContext {
        route: RouteId::new(),
        stream: StreamId::new(),
        epoch: 1,
    };
    let mut src = Endpoint::new(&mut SessionKeys::new(&[25; 32], session, a, b), ctx, 1, 2);
    let mut dst = Endpoint::new(&mut SessionKeys::new(&[25; 32], session, b, a), ctx, 2, 1);
    let deadline = Instant::now() + Duration::from_secs(2);
    assert_eq!(dst.media.try_network_receive(deadline).unwrap(), None);
    for seq in 0..8 {
        src.media.network_send(&[seq], deadline).unwrap();
    }
    assert_eq!(src.transfer_to(&dst), 8);
    for seq in 0..8 {
        assert_eq!(
            dst.media.try_network_receive(deadline).unwrap(),
            Some(vec![seq])
        );
    }
    assert_eq!(dst.media.try_network_receive(deadline).unwrap(), None);
    assert!(dst.transfer_to(&src) > 0);
    assert_eq!(src.media.try_network_receive(deadline).unwrap(), None);
    assert!(!src.media.has_outstanding());
}

#[test]
fn coalesced_ack_full_receiver_and_idle_tail_repair() {
    let (a, b, s) = (NodeId::new(), NodeId::new(), SessionId::new());
    let ctx = StreamContext {
        route: RouteId::new(),
        stream: StreamId::new(),
        epoch: 1,
    };
    let mut src = Endpoint::new(&mut SessionKeys::new(&[23; 32], s, a, b), ctx, 1, 2);
    let mut dst = Endpoint::new(&mut SessionKeys::new(&[23; 32], s, b, a), ctx, 2, 1);
    let deadline = Instant::now() + Duration::from_secs(6);
    // The first missing sequence gets an immediate ACK. Later slices of that
    // same gap share cumulative ACKs; the missing slice unlocks the whole burst.
    let burst = [[3; 1144]; 40];
    src.media
        .send_batch(burst.iter().map(|u| u.as_slice()), deadline)
        .unwrap();
    let first = src.plane.input.as_ref().unwrap().try_recv().unwrap();
    assert_eq!(src.transfer_to(&dst), 39);
    dst.media.poll_outbound(deadline).unwrap();
    assert_eq!(dst.transfer_to(&src), 4); // gap, 16, 16, tail
    dst.ingress.send((Carrier::Datagram, first.record)).unwrap();
    for _ in 0..40 {
        assert_eq!(dst.media.network_receive(deadline).unwrap(), [3; 1144]);
    }
    assert_eq!(dst.transfer_to(&src), 1);
    src.media.flush(deadline).unwrap();
    for _ in 0..64 {
        // Two frames sent without any peer activity between writes.
        let frame = [[1; 1144]; 32];
        for _ in 0..2 {
            src.media
                .send_batch(frame.iter().map(|u| u.as_slice()), deadline)
                .unwrap();
        }
        assert_eq!(src.transfer_to(&dst), 64);
        dst.media.poll_outbound(deadline).unwrap();
        assert_eq!(dst.transfer_to(&src), 4);
        src.media.flush(deadline).unwrap();
    }
    src.media
        .send_batch([b"tail".as_slice()], deadline)
        .unwrap();
    assert_eq!(src.transfer_to(&dst), 1);
    dst.media.poll_outbound(deadline).unwrap();
    assert_eq!(dst.transfer_to(&src), 1);
    src.media.poll_outbound(deadline).unwrap();
    assert!(src.media.has_outstanding());
    for _ in 0..4096 {
        assert_eq!(dst.media.network_receive(deadline).unwrap(), [1; 1144]);
    }
    // No further application writes. Drop one retransmission, then deliver its retry.
    for lose in [true, false] {
        loop {
            assert!(Instant::now() < deadline);
            src.media.poll_outbound(deadline).unwrap();
            if let Ok(packet) = src.plane.input.as_ref().unwrap().try_recv() {
                if !lose {
                    dst.ingress
                        .send((Carrier::Datagram, packet.record))
                        .unwrap();
                }
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
    }
    assert_eq!(dst.media.network_receive(deadline).unwrap(), b"tail");
    assert_eq!(dst.transfer_to(&src), 1);
    src.media.flush(deadline).unwrap();
    assert!(!src.media.has_outstanding());
}

#[test]
fn sixty_hz_video_frames_share_a_window_with_one_frame_of_ack_delay() {
    let (a, b, session) = (NodeId::new(), NodeId::new(), SessionId::new());
    let ctx = StreamContext {
        route: RouteId::new(),
        stream: StreamId::new(),
        epoch: 1,
    };
    let mut src = Endpoint::new(&mut SessionKeys::new(&[38; 32], session, a, b), ctx, 1, 2);
    let mut dst = Endpoint::new(&mut SessionKeys::new(&[38; 32], session, b, a), ctx, 2, 1);
    src.plane.shared.active.lock().unwrap().2 = Some(Duration::from_millis(16));
    let start = Instant::now();
    let deadline = start + Duration::from_secs(8);
    // 80 slices per synthetic AU at 60 Hz, or 43.9 Mbit/s of video.
    for frame in 0u8..120 {
        let due = start + Duration::from_nanos(u64::from(frame) * 1_000_000_000 / 60);
        thread::sleep(due.saturating_duration_since(Instant::now()));
        let unit = [frame; 1144];
        src.media
            .send_batch(std::iter::repeat_n(unit.as_slice(), 80), deadline)
            .unwrap();
        // ACKs from the previous frame become available only after the next write.
        dst.transfer_to(&src);
        src.transfer_to(&dst);
        for _ in 0..80 {
            assert_eq!(dst.media.network_receive(deadline).unwrap(), unit);
        }
    }
    dst.transfer_to(&src);
    src.media.flush(deadline).unwrap();
    println!(
        "synthetic AUs=120 bytes={} intervals_fps={:.2}",
        120 * 80 * 1144,
        119.0 / start.elapsed().as_secs_f64()
    );
}

#[test]
fn edge_binding_survives_a_2500_ms_outage_without_extending_other_media() {
    let plane = CapyDataPlane::new();
    let ordinary = plane
        .register_media(NonZeroU64::new(10).unwrap(), Delivery::OrderedReliable)
        .unwrap();
    let edge = plane
        .register_edge_media(NonZeroU64::new(11).unwrap())
        .unwrap();
    expire_receivers(&plane.shared, Duration::from_millis(2500));
    assert!(!ordinary.live());
    assert!(edge.live());
    expire_receivers(&plane.shared, EDGE_OUTAGE);
    assert!(!edge.live());
}
