use capyio_core::{NodeId, RouteId, SessionId, StreamId};
use capyio_display_transport::{
    cursor::{CursorPosition, CursorShape, ShapeKind},
    office_video::{OfficeCodec, OfficePicture},
};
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
fn local() -> CarrierSet {
    let mut s = CarrierSet::new();
    s.bind(Address {
        id: id(1),
        bearer: Bearer::Lan,
        carrier: Carrier::Datagram,
        interface: 1,
        addr: (Ipv4Addr::LOCALHOST, 0).into(),
    })
    .unwrap();
    s
}
fn media(
    plane: &CapyDataPlane,
    keys: &mut SessionKeys,
    ctx: StreamContext,
    handles: (u64, u64),
    mode: Delivery,
) -> MediaChannel {
    let (sender, rx) = mpsc::sync_channel(1);
    sender
        .send(keys.sender(Some(ctx), 1, id(handles.1)).unwrap())
        .unwrap();
    PreparedMedia {
        receiver: keys.receiver(Some(ctx), 1, id(handles.0)).unwrap(),
        sender: rx,
        mode,
        port: plane.register(id(handles.0)).unwrap(),
        rotations: Default::default(),
        session_live: Arc::new(AtomicBool::new(true)),
    }
    .activate(Duration::ZERO)
    .unwrap()
}

#[test]
fn windows_to_android_decoder_and_cursor_ingress() {
    loopback(true);
}
#[cfg(windows)]
#[test]
fn windows_to_windows_decoder_and_cursor_ingress() {
    loopback(false);
}
fn loopback(android: bool) {
    let (sender, receiver, session) = (NodeId::new(), NodeId::new(), SessionId::new());
    let (mut a, mut b) = (CapyDataPlane::new(), CapyDataPlane::new());
    let (mut ka, mut kb) = (
        SessionKeys::new(&[45; 32], session, sender, receiver),
        SessionKeys::new(&[45; 32], session, receiver, sender),
    );
    let video = StreamContext {
        route: RouteId::new(),
        stream: StreamId::new(),
        epoch: 2,
    };
    let cursor = StreamContext {
        stream: StreamId::new(),
        ..video
    };
    let mut va = media(&a, &mut ka, video, (11, 12), Delivery::OrderedReliable);
    let mut vb = media(&b, &mut kb, video, (12, 11), Delivery::OrderedReliable);
    let mut ca = media(&a, &mut ka, cursor, (21, 22), Delivery::DeadlineDatagram);
    let mut cb = media(&b, &mut kb, cursor, (22, 21), Delivery::DeadlineDatagram);
    let (la, lb) = (local(), local());
    let aa = la.addresses().collect();
    let ab = lb.addresses().collect();
    a.start(
        la,
        ab,
        true,
        false,
        ka.sender(None, 1, id(41)).unwrap(),
        ka.receiver(None, 1, id(42)).unwrap(),
    )
    .unwrap();
    b.start(
        lb,
        aa,
        false,
        false,
        kb.sender(None, 1, id(42)).unwrap(),
        kb.receiver(None, 1, id(41)).unwrap(),
    )
    .unwrap();
    // Synthetic access unit deliberately spans multiple reliable windows.
    let mut annex_b = vec![32; 80_000];
    annex_b[..5].copy_from_slice(&[0, 0, 0, 1, 0x65]);
    let picture = OfficePicture {
        codec: OfficeCodec::Avc,
        key: true,
        presentation_us: 22,
        annex_b,
    };
    let shape = CursorShape::new(ShapeKind::Monochrome, 16, 16, (0, 0), &[128; 64]).unwrap();
    let pos = CursorPosition {
        x_norm: 128,
        y_norm: 256,
        visible: true,
        shape: shape.id(),
    };
    let deadline = Instant::now() + Duration::from_secs(8);
    let sink = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(8);
        let (picture, pos, next) = if android {
            use capyio_android_display::office::{PointerInput, video};
            let au = video(&mut vb, OfficeCodec::Avc, deadline).unwrap();
            let picture = OfficePicture {
                codec: OfficeCodec::Avc,
                key: au[0] == 1,
                presentation_us: u64::from_be_bytes(au[1..9].try_into().unwrap()),
                annex_b: au[9..].to_vec(),
            };
            let mut pointer = PointerInput::new(cb);
            assert!(pointer.poll(deadline).unwrap().is_empty());
            let first = pointer.poll(deadline).unwrap();
            assert!(first.len() > 38);
            let pos = CursorPosition::parse(&first[..38]).unwrap();
            let next = pointer.poll(deadline).unwrap();
            assert_eq!(next.len(), 38);
            pointer.reset_renderer();
            let replay = pointer.poll(deadline).unwrap();
            assert_eq!(&replay[..38], &next);
            assert_eq!(&replay[38..], &first[38..]);
            pointer.presented();
            (picture, pos, CursorPosition::parse(&next).unwrap())
        } else {
            #[cfg(windows)]
            {
                let picture = capyio_windows_display::receiver::read_access_unit(
                    &mut vb,
                    OfficeCodec::Avc,
                    deadline,
                )
                .unwrap()
                .unwrap();
                let mut overlay = capyio_display_transport::cursor::CursorOverlay::default();
                assert!(
                    overlay
                        .update(&cb.network_receive(deadline).unwrap())
                        .unwrap()
                        .is_none()
                );
                let (pos, s) = overlay
                    .update(&cb.network_receive(deadline).unwrap())
                    .unwrap()
                    .unwrap();
                assert_eq!(s.unwrap().id(), pos.shape);
                let next = overlay
                    .update(&cb.network_receive(deadline).unwrap())
                    .unwrap()
                    .unwrap()
                    .0;
                (picture, pos, next)
            }
            #[cfg(not(windows))]
            unreachable!()
        };
        assert_eq!(next.shape, pos.shape);
        assert_eq!(next.x_norm, 65535);
        assert!(
            matches!(vb.network_receive(Instant::now()+Duration::from_millis(120)),Err(Error::Io(e)) if e.kind()==std::io::ErrorKind::TimedOut)
        );
        (picture, pos)
    });
    picture.send(&mut va, deadline).unwrap();
    va.flush(deadline).unwrap();
    assert!(pos.send(&mut ca, deadline).unwrap());
    for part in shape.packets() {
        assert!(ca.send_deadline(&part, deadline).unwrap());
    }
    assert!(
        CursorPosition {
            x_norm: 65535,
            ..pos
        }
        .send(&mut ca, deadline)
        .unwrap()
    );
    assert_eq!(sink.join().unwrap(), (picture, pos));
}
