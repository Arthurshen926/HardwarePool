use capyio_core::{NodeId, RouteId, SessionId, StreamId};
use capyio_transport::*;
use std::{
    net::Ipv4Addr,
    num::NonZeroU64,
    sync::{Arc, atomic::AtomicBool, mpsc},
    thread,
    time::{Duration, Instant},
};
fn id(n: u64) -> NonZeroU64 {
    NonZeroU64::new(n).unwrap()
}
fn sockets() -> CarrierSet {
    let mut set = CarrierSet::new();
    for (n, bearer, carrier) in [
        (1, Bearer::AdbUsb, Carrier::FramedStream),
        (4, Bearer::Lan, Carrier::Datagram),
        (5, Bearer::Tailscale, Carrier::Datagram),
    ] {
        set.bind(Address {
            id: id(n),
            bearer,
            carrier,
            interface: 1,
            addr: (Ipv4Addr::LOCALHOST, 0).into(),
        })
        .unwrap();
    }
    set
}
fn channel(
    plane: &CapyDataPlane,
    keys: &mut SessionKeys,
    c: StreamContext,
    local: u64,
    peer: u64,
) -> MediaChannel {
    let (s, rx) = mpsc::sync_channel(1);
    s.send(keys.sender(Some(c), 1, id(peer)).unwrap()).unwrap();
    PreparedMedia {
        receiver: keys.receiver(Some(c), 1, id(local)).unwrap(),
        sender: rx,
        mode: Delivery::OrderedReliable,
        port: plane
            .register_media(id(local), Delivery::OrderedReliable)
            .unwrap(),
        rotations: Default::default(),
        session_live: Arc::new(AtomicBool::new(true)),
    }
    .activate(Duration::ZERO)
    .unwrap()
}
fn wait_for(a: &CapyDataPlane, b: &CapyDataPlane, expected: Bearer) {
    let until = Instant::now() + Duration::from_secs(6);
    while ![a, b]
        .iter()
        .all(|p| p.active().1.is_some_and(|c| c.bearer == expected))
    {
        assert!(
            Instant::now() < until,
            "{:?} {:?} expected {expected:?}",
            a.active(),
            b.active()
        );
        thread::sleep(Duration::from_millis(5));
    }
}
#[test]
fn bytes_route_promotes_and_fails_over_without_resetting_delivery() {
    let (a, b, s) = (NodeId::new(), NodeId::new(), SessionId::new());
    let ctx = StreamContext {
        route: RouteId::new(),
        stream: StreamId::new(),
        epoch: 7,
    };
    let (mut ka, mut kb) = (
        SessionKeys::new(&[17; 32], s, a, b),
        SessionKeys::new(&[17; 32], s, b, a),
    );
    let (mut left, mut right) = (CapyDataPlane::new(), CapyDataPlane::new());
    let (sa, sb) = (sockets(), sockets());
    let la: Vec<_> = sa.addresses().collect();
    let lb: Vec<_> = sb.addresses().collect();
    for hub in [&left, &right] {
        hub.withdraw(id(1)).unwrap();
        hub.withdraw(id(4)).unwrap();
    }
    let mut sender = channel(&left, &mut ka, ctx, 11, 12);
    let mut receiver = channel(&right, &mut kb, ctx, 12, 11);
    left.start(
        sa,
        lb.clone(),
        true,
        true,
        ka.sender(None, 1, id(20)).unwrap(),
        ka.receiver(None, 1, id(21)).unwrap(),
    )
    .unwrap();
    right
        .start(
            sb,
            la.clone(),
            false,
            false,
            kb.sender(None, 1, id(21)).unwrap(),
            kb.receiver(None, 1, id(20)).unwrap(),
        )
        .unwrap();
    wait_for(&left, &right, Bearer::Tailscale);
    // Send one large AU (over two complete delivery windows) on the proven UDP path.
    // The receiver checks every full-size slice in order across cumulative ACK advances.
    let deadline = Instant::now() + Duration::from_secs(8);
    let pieces: Vec<_> = (0..1100u32)
        .map(|seq| {
            let mut unit = [0x5a; 1144];
            unit[..4].copy_from_slice(&seq.to_be_bytes());
            unit
        })
        .collect();
    thread::scope(|scope| {
        let sink = scope.spawn(|| {
            for expected in &pieces {
                assert_eq!(receiver.network_receive(deadline).unwrap(), expected);
            }
        });
        sender
            .send_batch(
                pieces.iter().map(|unit| unit.as_slice()).filter(|_| true),
                deadline,
            )
            .unwrap();
        sender.flush(deadline).unwrap();
        sink.join().unwrap();
    });
    let stop = Arc::new(AtomicBool::new(false));
    let end = stop.clone();
    let sink = thread::spawn(move || {
        let mut last = None;
        let mut max_gap = Duration::ZERO;
        for seq in 0u64.. {
            let body = receiver
                .network_receive(Instant::now() + Duration::from_secs(8))
                .unwrap();
            if body == b"done" {
                return (seq, max_gap);
            }
            assert_eq!(body, seq.to_be_bytes());
            let now = Instant::now();
            if let Some(previous) = last.replace(now) {
                max_gap = max_gap.max(now - previous);
            }
        }
        unreachable!()
    });
    let source = thread::spawn(move || {
        let mut seq = 0u64;
        while !end.load(std::sync::atomic::Ordering::Acquire) {
            sender
                .network_send(&seq.to_be_bytes(), Instant::now() + Duration::from_secs(2))
                .unwrap();
            seq += 1;
            thread::sleep(Duration::from_millis(5));
        }
        sender
            .network_send(b"done", Instant::now() + Duration::from_secs(2))
            .unwrap();
        sender
            .flush(Instant::now() + Duration::from_secs(2))
            .unwrap();
        seq
    });
    let mut samples = vec![left.active_rtt().unwrap().as_micros()];
    for (idx, bearer) in [(1, Bearer::Lan), (0, Bearer::AdbUsb)] {
        left.offer_target(lb[idx]).unwrap();
        right.offer_target(la[idx]).unwrap();
        wait_for(&left, &right, bearer);
        samples.push(left.active_rtt().unwrap().as_micros());
    }
    // A stream-only caller can exchange a full 64 KiB record on the framed socket.
    let large_ctx = Some(StreamContext {
        stream: StreamId::new(),
        ..ctx
    });
    let outbound = left.register(id(30)).unwrap();
    let inbound = right.register(id(31)).unwrap();
    let mut tx = ka.sender(large_ctx, 1, id(31)).unwrap();
    let mut rx = kb.receiver(large_ctx, 1, id(31)).unwrap();
    let body = vec![0xb2; MAX_STREAM_PLAINTEXT];
    outbound
        .send(
            tx.seal(Carrier::FramedStream, Kind::Data, &body).unwrap(),
            Instant::now() + Duration::from_secs(2),
        )
        .unwrap();
    let (carrier, mut packet) = inbound.receive(Duration::from_secs(2)).unwrap();
    assert_eq!(carrier, Carrier::FramedStream);
    assert_eq!(rx.open(carrier, &mut packet).unwrap().body, body);
    let unplug = Instant::now();
    left.withdraw(id(1)).unwrap();
    // Only the unplugging peer receives the local event. Its peer sees TCP EOF.
    wait_for(&left, &right, Bearer::Lan);
    let gap = unplug.elapsed();
    left.withdraw(id(4)).unwrap();
    // UDP has no EOF; the other peer must discover loss by missing authenticated probes.
    wait_for(&left, &right, Bearer::Tailscale);
    thread::sleep(Duration::from_millis(50));
    stop.store(true, std::sync::atomic::Ordering::Release);
    let sent = source.join().unwrap();
    let (delivered, max_gap) = sink.join().unwrap();
    let stale = left.register(id(99)).unwrap();
    left.withdraw(id(5)).unwrap();
    right.withdraw(id(5)).unwrap();
    let timeout = Instant::now() + Duration::from_secs(4);
    loop {
        if matches!(
            stale.receive(Duration::from_millis(25)),
            Err(Error::Expired)
        ) {
            break;
        }
        assert!(Instant::now() < timeout);
    }
    left.offer_target(lb[2]).unwrap();
    right.offer_target(la[2]).unwrap();
    wait_for(&left, &right, Bearer::Tailscale);
    assert!(matches!(
        stale.send(vec![], Instant::now()),
        Err(Error::Expired)
    ));
    assert!(left.register(id(100)).is_ok());
    assert!(sent > 10);
    assert_eq!(sent, delivered);
    println!(
        "loopback route={} stream={} epoch={} generation=1 delivered=0..{} missing=0 duplicates=0 max_presentation_gap_us={} unplug_to_warm_path_us={} sampled_smoothed_rtt_us={samples:?}",
        ctx.route,
        ctx.stream,
        ctx.epoch,
        delivered - 1,
        max_gap.as_micros(),
        gap.as_micros()
    );
}

#[test]
fn lost_ack_retries_same_unit_with_new_number_on_fragmented_tcp() {
    use std::{
        io::Write,
        net::{TcpListener, TcpStream, UdpSocket},
    };
    let (a, b, s) = (NodeId::new(), NodeId::new(), SessionId::new());
    let ctx = StreamContext {
        route: RouteId::new(),
        stream: StreamId::new(),
        epoch: 1,
    };
    let (mut ka, mut kb) = (
        SessionKeys::new(&[77; 32], s, a, b),
        SessionKeys::new(&[77; 32], s, b, a),
    );
    let (mut tx, mut rx) = (
        ka.sender(Some(ctx), 1, id(1)).unwrap(),
        kb.receiver(Some(ctx), 1, id(1)).unwrap(),
    );
    let (mut ack_tx, mut ack_rx) = (
        kb.sender(Some(ctx), 1, id(2)).unwrap(),
        ka.receiver(Some(ctx), 1, id(2)).unwrap(),
    );
    let mut source = UnitSender::new(Delivery::OrderedReliable);
    let mut sink = UnitReceiver::new(Delivery::OrderedReliable);
    // The same CAVC access-unit fixture used by the native Android encoder and Windows decoder.
    let body = &[
        0x43, 0x41, 0x56, 0x43, 0x01, 0x01, 0x02, 0x05, 0x00, 0x38, 0x00, 0x00, 0x00, 0x01, 0x02,
        0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x07, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x03, 0x0d, 0x40, 0x00, 0x00, 0x00, 0x07, 0x00, 0x00, 0x00, 0x01,
        0x65, 0x88, 0x84,
    ][..];
    let captured = |carrier: &str, record: &[u8]| {
        assert!(record.windows(4).all(|bytes| bytes != b"CAVC"));
        assert!(
            record
                .windows(7)
                .all(|bytes| bytes != &body[body.len() - 7..])
        );
        let hex = record
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        println!(
            "fixture_socket_received {carrier} record_bytes={} hex={hex}",
            record.len()
        );
    };
    let packet = source
        .send(&mut tx, Carrier::Datagram, body, Instant::now())
        .unwrap();
    let udp = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    udp.send_to(&packet, udp.local_addr().unwrap()).unwrap();
    let mut data = [0; 1200];
    let n = udp.recv(&mut data).unwrap();
    assert!(data[..n].windows(body.len()).all(|w| w != body));
    captured("UDP", &data[..n]);
    let original = rx.open(Carrier::Datagram, &mut data[..n]).unwrap();
    let mut units = vec![];
    sink.receive(&original, |b| units.push(b.to_vec())).unwrap();
    let _lost = sink.ack(&mut ack_tx, Carrier::Datagram).unwrap();
    let retry = source
        .retries(&mut tx, Carrier::FramedStream)
        .next()
        .unwrap()
        .unwrap();
    assert_ne!(&packet[20..28], &retry[20..28]);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let mut dial = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (mut tcp, _) = listener.accept().unwrap();
    let mut frame = vec![];
    write_frame(&mut frame, &retry).unwrap();
    for chunk in frame.chunks(3) {
        dial.write_all(chunk).unwrap();
    }
    let mut recv = read_frame_before(&mut tcp, Instant::now() + Duration::from_secs(1)).unwrap();
    assert!(recv.windows(body.len()).all(|w| w != body));
    captured("framed-TCP", &recv);
    let retried = rx.open(Carrier::FramedStream, &mut recv).unwrap();
    sink.receive(&retried, |b| units.push(b.to_vec())).unwrap();
    let ack = sink.ack(&mut ack_tx, Carrier::FramedStream).unwrap();
    write_frame(&mut tcp, &ack).unwrap();
    let mut bytes = read_frame_before(&mut dial, Instant::now() + Duration::from_secs(1)).unwrap();
    source
        .acknowledge(&ack_rx.open(Carrier::FramedStream, &mut bytes).unwrap())
        .unwrap();
    assert_eq!(units, [body.to_vec()]);
    assert_eq!(source.outstanding(), 0);
}
