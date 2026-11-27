use capyio_core::{NodeId, RouteId, SessionId, StreamId};
use capyio_edge_kvm::{
    Event, Held, Lane,
    clipboard::{Clipboard, digest},
    transfer,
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
fn authorized_ordered_lanes_deliver_key_reset_and_deduplicate_rich_clipboard() {
    let (sender, receiver, session) = (NodeId::new(), NodeId::new(), SessionId::new());
    let (mut a, mut b) = (CapyDataPlane::new(), CapyDataPlane::new());
    let (mut ka, mut kb) = (
        SessionKeys::new(&[45; 32], session, sender, receiver),
        SessionKeys::new(&[45; 32], session, receiver, sender),
    );
    let input = StreamContext {
        route: RouteId::new(),
        stream: StreamId::new(),
        epoch: 2,
    };
    let clip = StreamContext {
        stream: StreamId::new(),
        ..input
    };
    let mut va = media(&a, &mut ka, input, (11, 12), Delivery::OrderedReliable);
    let mut vb = media(&b, &mut kb, input, (12, 11), Delivery::OrderedReliable);
    let mut ca = media(&a, &mut ka, clip, (21, 22), Delivery::OrderedReliable);
    let mut cb = media(&b, &mut kb, clip, (22, 21), Delivery::OrderedReliable);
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

    let item = Clipboard {
        text: Some("Office 跨屏".repeat(15000)),
        html: Some("<p>Office</p>".into()),
        png: None,
    };
    let id = digest(&item.encode().unwrap());
    let sink = thread::spawn(move || {
        let mut held = Held::default();
        let mut events = Vec::new();
        for _ in 0..2 {
            let bytes = vb
                .network_receive(Instant::now() + Duration::from_secs(6))
                .unwrap();
            held.apply(Event::decode(&bytes, Lane::Keyboard).unwrap(), |e| {
                events.push(e);
                Ok::<_, ()>(())
            })
            .unwrap();
        }
        assert_eq!(events, [Event::Key(30, true), Event::Key(30, false)]);
        let mut writes = 0;
        for existing in [None, Some(id)] {
            let offer = cb
                .network_receive(Instant::now() + Duration::from_secs(6))
                .unwrap();
            assert_eq!(
                transfer::receive(
                    &mut cb,
                    &offer,
                    existing,
                    || true,
                    |i| {
                        assert_eq!(digest(&i.encode()?), id);
                        writes += 1;
                        Ok(())
                    }
                )
                .unwrap(),
                id
            );
        }
        assert_eq!(writes, 1);
    });
    for e in [Event::Key(30, true), Event::Reset] {
        va.network_send(&e.encode(), Instant::now() + Duration::from_secs(6))
            .unwrap();
    }
    va.flush(Instant::now() + Duration::from_secs(6)).unwrap();
    for _ in 0..2 {
        transfer::send(&mut ca, &item, || true).unwrap();
    }
    sink.join().unwrap();
}
