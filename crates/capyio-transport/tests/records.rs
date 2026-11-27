use capyio_core::{NodeId, RouteId, SessionId, StreamId};
use capyio_transport::*;
use std::{
    io::{self, Cursor, Read},
    num::NonZeroU64,
    time::{Duration, Instant},
};
fn ids() -> (NodeId, NodeId, SessionId, StreamContext) {
    let id = |b: u8| {
        let a = format!("{b:02x}").repeat(16);
        format!(
            "{}-{}-{}-{}-{}",
            &a[..8],
            &a[8..12],
            &a[12..16],
            &a[16..20],
            &a[20..]
        )
    };
    (
        id(1).parse().unwrap(),
        id(2).parse().unwrap(),
        id(3).parse().unwrap(),
        StreamContext {
            route: id(4).parse::<RouteId>().unwrap(),
            stream: id(5).parse::<StreamId>().unwrap(),
            epoch: 6,
        },
    )
}
fn roots() -> (SessionKeys, SessionKeys, StreamContext) {
    let (a, b, s, c) = ids();
    (
        SessionKeys::new(&[0x42; 32], s, a, b),
        SessionKeys::new(&[0x42; 32], s, b, a),
        c,
    )
}
const H: NonZeroU64 = NonZeroU64::new(0x1122334455667788).unwrap();
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
#[test]
fn independent_golden_and_authentication() {
    let (a, b, s, c) = ids();
    assert_eq!(
        hex(&exporter_context(b, a, s, [7; 16])),
        "01010101010101010101010101010101020202020202020202020202020202020303030303030303030303030303030307070707070707070707070707070707"
    );
    let (mut local, mut peer, _) = roots();
    let mut tx = local.sender(Some(c), 1, H).unwrap();
    let mut rx = peer.receiver(Some(c), 1, H).unwrap();
    assert!(local.sender(Some(c), 1, NonZeroU64::MIN).is_err());
    let body = [&9u64.to_be_bytes()[..], b"CDP1 byte fixture"].concat();
    let _ = tx.seal(Carrier::Datagram, Kind::Data, &body).unwrap();
    let mut record = tx.seal(Carrier::Datagram, Kind::Data, &body).unwrap();
    assert_eq!(
        hex(&record),
        "4344503101010020112233445566778800000001000000000000000100000019957fee575141e45bffffd7d5f05b3534f2e42b3b6f39e3968d475f6c59a1f6f6d4f3ea69e793c73d04"
    );
    for i in 0..record.len() {
        let mut forged = record.clone();
        forged[i] ^= 1;
        assert!(rx.open(Carrier::Datagram, &mut forged).is_err(), "{i}");
    }
    let mut forged = record.clone();
    forged[20..28].copy_from_slice(&0xffff_fffeu64.to_be_bytes());
    assert!(matches!(
        rx.open(Carrier::Datagram, &mut forged),
        Err(Error::Authentication)
    ));
    for other in [
        StreamContext { epoch: 7, ..c },
        StreamContext {
            route: RouteId::new(),
            ..c
        },
        StreamContext {
            stream: StreamId::new(),
            ..c
        },
    ] {
        let mut wrong = peer.receiver(Some(other), 1, H).unwrap();
        assert!(wrong.open(Carrier::Datagram, &mut record.clone()).is_err());
    }
    let mut reversed = local.receiver(Some(c), 1, H).unwrap();
    assert!(
        reversed
            .open(Carrier::Datagram, &mut record.clone())
            .is_err()
    );
    let mut restarted = SessionKeys::new(&[0x43; 32], s, b, a)
        .receiver(Some(c), 1, H)
        .unwrap();
    assert!(
        restarted
            .open(Carrier::Datagram, &mut record.clone())
            .is_err()
    );
    assert_eq!(rx.open(Carrier::Datagram, &mut record).unwrap().body, body);
}
#[test]
fn replay_boundaries_and_carrier_share_one_window() {
    let (mut local, mut peer, c) = roots();
    let mut tx = local.sender(Some(c), 1, H).unwrap();
    let mut rx = peer.receiver(Some(c), 1, H).unwrap();
    let records: Vec<_> = (0..=2100u64)
        .map(|seq| {
            tx.seal(Carrier::Datagram, Kind::Data, &seq.to_be_bytes())
                .unwrap()
        })
        .collect();
    assert!(
        rx.open(Carrier::FramedStream, &mut records[64].clone())
            .is_ok()
    );
    assert!(rx.open(Carrier::Datagram, &mut records[1].clone()).is_ok());
    rx.open(Carrier::Datagram, &mut records[0].clone()).unwrap();
    rx.open(Carrier::Datagram, &mut records[1024].clone())
        .unwrap();
    for i in (2..1024).rev().filter(|i| *i != 64) {
        rx.open(Carrier::Datagram, &mut records[i].clone()).unwrap();
    }
    for seq in [0, 1, 64, 960, 1023, 1024] {
        assert!(matches!(
            rx.open(Carrier::Datagram, &mut records[seq].clone()),
            Err(Error::Replay)
        ));
    }
    rx.open(Carrier::Datagram, &mut records[2100].clone())
        .unwrap();
    rx.open(Carrier::Datagram, &mut records[1077].clone())
        .unwrap();
    assert!(matches!(
        rx.open(Carrier::Datagram, &mut records[1076].clone()),
        Err(Error::Replay)
    ));
}
struct Tiny(Cursor<Vec<u8>>);
impl Read for Tiny {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = b.len().min(3);
        self.0.read(&mut b[..n])
    }
}
#[test]
fn bounded_fragmented_stream_and_datagram() {
    let (mut local, _, c) = roots();
    let mut tx = local.sender(Some(c), 1, H).unwrap();
    assert!(tx.seal(Carrier::Datagram, Kind::Data, &[0; 1153]).is_err());
    assert_eq!(
        tx.seal(Carrier::Datagram, Kind::Data, &[0; 1152])
            .unwrap()
            .len(),
        1200
    );
    let sealed = tx
        .seal(Carrier::FramedStream, Kind::Data, &vec![0; 65536])
        .unwrap();
    let mut frame = Vec::new();
    write_frame(&mut frame, &sealed).unwrap();
    assert_eq!(
        read_frame(&mut Tiny(Cursor::new(frame.clone()))).unwrap(),
        sealed
    );
    frame.pop();
    assert!(read_frame(&mut &frame[..]).is_err());
    for n in [47, 65536 + 49, u32::MAX] {
        assert!(matches!(
            read_frame(&mut &n.to_be_bytes()[..]),
            Err(Error::Invalid)
        ));
    }
}
#[test]
fn bounded_ordered_and_deadline_delivery() {
    let (mut local, mut peer, c) = roots();
    let mut tx = local.sender(Some(c), 1, H).unwrap();
    let mut rx = peer.receiver(Some(c), 1, H).unwrap();
    let mut sender = UnitSender::new(Delivery::OrderedReliable);
    let mut ordered = UnitReceiver::new(Delivery::OrderedReliable);
    let mut deadline = UnitReceiver::new(Delivery::DeadlineDatagram);
    let packets: Vec<_> = (0..512u16)
        .map(|n| {
            sender
                .send(&mut tx, Carrier::Datagram, &n.to_be_bytes(), Instant::now())
                .unwrap()
        })
        .collect();
    assert!(matches!(
        sender.send(&mut tx, Carrier::Datagram, &[], Instant::now()),
        Err(Error::Capacity)
    ));
    let mut got = vec![];
    for i in (0..512).rev() {
        let mut packet = packets[i].clone();
        let record = rx.open(Carrier::Datagram, &mut packet).unwrap();
        ordered
            .receive(&record, |data| {
                got.push(u16::from_be_bytes(data.try_into().unwrap()))
            })
            .unwrap();
        deadline.receive(&record, |_| ()).unwrap();
    }
    assert_eq!(got, (0..512).collect::<Vec<_>>());
    assert_eq!(deadline.gaps, 511);
    let mut bytes = UnitSender::new(Delivery::OrderedReliable);
    for _ in 0..64 {
        bytes
            .send(
                &mut tx,
                Carrier::FramedStream,
                &vec![0; 65528],
                Instant::now(),
            )
            .unwrap();
    }
    assert!(matches!(
        bytes.send(&mut tx, Carrier::FramedStream, &[], Instant::now()),
        Err(Error::Capacity)
    ));
    assert!(matches!(
        UnitSender::new(Delivery::DeadlineDatagram).send(
            &mut tx,
            Carrier::Datagram,
            b"late",
            Instant::now() - Duration::from_secs(1)
        ),
        Err(Error::Expired)
    ));
}
