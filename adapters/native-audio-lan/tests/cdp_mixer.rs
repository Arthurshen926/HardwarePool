#![cfg(feature = "cdp")]
use capyio_audio::{
    AudioMediaPacket, AudioMediaStreamBinding, AudioStreamSpec,
    codec::OpusBlockCodec,
    mixer::{AudioBearer, InputResult, SinkMixer},
};
use capyio_core::{NodeId, RouteId, SessionId, StreamId};
use capyio_native_audio_lan::{
    NativeLanReassembler, NativeLanReassemblyOutcome,
    cdp::{AudioCodingPreference, AudioWire},
    encode_native_lan_fragment,
};
use capyio_transport::{
    Address, Bearer, CapyDataPlane, Carrier, CarrierSet, Delivery, MediaChannel, PreparedMedia,
    SessionKeys, StreamContext,
};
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

fn carrier(bearer: Bearer) -> CarrierSet {
    let mut sockets = CarrierSet::new();
    sockets
        .bind(Address {
            id: id(1),
            bearer,
            carrier: Carrier::Datagram,
            interface: 1,
            addr: (Ipv4Addr::LOCALHOST, 0).into(),
        })
        .unwrap();
    sockets
}

fn channel(
    plane: &CapyDataPlane,
    keys: &mut SessionKeys,
    binding: &AudioMediaStreamBinding,
    local: u64,
    remote: u64,
) -> MediaChannel {
    let context = Some(StreamContext {
        route: binding.route_id,
        stream: binding.stream_id,
        epoch: binding.stream_epoch.into(),
    });
    let (tx, rx) = mpsc::sync_channel(1);
    tx.send(keys.sender(context, 1, id(remote)).unwrap())
        .unwrap();
    PreparedMedia {
        receiver: keys.receiver(context, 1, id(local)).unwrap(),
        sender: rx,
        session_live: Arc::new(AtomicBool::new(true)),
        mode: Delivery::DeadlineDatagram,
        port: plane.register(id(local)).unwrap(),
        rotations: Default::default(),
    }
    .activate(Duration::ZERO)
    .unwrap()
}

#[test]
fn three_independently_keyed_pcm_routes_mix_after_encrypted_udp_delivery() {
    mix_audio_over(Bearer::Lan, AudioCodingPreference::Auto, false);
}

#[test]
fn low_rtt_tailscale_uses_opus_when_auto_and_pcm_when_forced() {
    mix_audio_over(Bearer::Tailscale, AudioCodingPreference::Auto, true);
    mix_audio_over(Bearer::Tailscale, AudioCodingPreference::Pcm, false);
}

struct UnexpectedOpus;
impl OpusBlockCodec for UnexpectedOpus {
    fn transform(&mut self, _: &[u8], _: &mut [u8], _: u64) -> Option<usize> {
        panic!("this route must retain PCM")
    }
}

// Preserve test samples while exercising encoded record framing on loopback.
struct ConstantCodec;
impl OpusBlockCodec for ConstantCodec {
    fn transform(&mut self, input: &[u8], output: &mut [u8], _: u64) -> Option<usize> {
        if input.len() == 2 {
            for sample in output[..3840].chunks_exact_mut(2) {
                sample.copy_from_slice(input);
            }
            Some(3840)
        } else {
            assert_eq!(input.len(), 3840);
            output[..2].copy_from_slice(&input[..2]);
            Some(2)
        }
    }
}

fn mix_audio_over(bearer: Bearer, preference: AudioCodingPreference, opus: bool) {
    let (a, b, session) = (NodeId::new(), NodeId::new(), SessionId::new());
    let mut ka = SessionKeys::new(&[38; 32], session, a, b);
    let mut kb = SessionKeys::new(&[38; 32], session, b, a);
    let (mut left, mut right) = (CapyDataPlane::new(), CapyDataPlane::new());
    let (la, lb) = (carrier(bearer), carrier(bearer));
    let remote = la.addresses().collect();
    left.start(
        la,
        lb.addresses().collect(),
        true,
        true,
        ka.sender(None, 1, id(20)).unwrap(),
        ka.receiver(None, 1, id(21)).unwrap(),
    )
    .unwrap();
    right
        .start(
            lb,
            remote,
            false,
            false,
            kb.sender(None, 1, id(21)).unwrap(),
            kb.receiver(None, 1, id(20)).unwrap(),
        )
        .unwrap();
    let deadline = || Instant::now() + Duration::from_secs(4);
    let start = deadline();
    while left.active().1.is_none() || right.active().1.is_none() {
        assert!(Instant::now() < start, "loopback path did not come up");
        thread::sleep(Duration::from_millis(5));
    }
    let mut mixer = SinkMixer::default();
    let mut played = Vec::new();
    for (index, amplitude) in [1024i16, 2048, 4096].into_iter().enumerate() {
        let binding = AudioMediaStreamBinding {
            session_id: session,
            route_id: RouteId::new(),
            stream_id: StreamId::new(),
            stream_epoch: 1,
            selected_spec: AudioStreamSpec::media_balanced(),
        };
        let local = 40 + index as u64 * 2;
        let mut source = channel(&left, &mut ka, &binding, local, local + 1);
        let mut sink = channel(&right, &mut kb, &binding, local + 1, local);
        let codec = || -> Box<dyn OpusBlockCodec> {
            if opus {
                Box::new(ConstantCodec)
            } else {
                Box::new(UnexpectedOpus)
            }
        };
        let mut tx = AudioWire::with_hifi(binding.clone(), Some(codec()), true).unwrap();
        let mut rx = AudioWire::with_hifi(binding.clone(), Some(codec()), true).unwrap();
        tx.set_coding_preference(preference);
        if bearer == Bearer::Tailscale {
            assert_eq!(tx.bearer(&source), AudioBearer::Tailscale);
            assert!(source.active_rtt().unwrap() <= Duration::from_millis(40));
        }
        let mut assembler = NativeLanReassembler::new(binding.clone(), 8).unwrap();
        let (_, mut input, controls) = mixer.attach(AudioBearer::Lan).unwrap();
        for sequence in 0..2 {
            let packet = AudioMediaPacket {
                stream_id: binding.stream_id,
                stream_epoch: 1,
                sequence,
                source_timestamp_micros: sequence * 10_000,
                first_sample_index: sequence * 480,
                sample_count: 480,
                discontinuity: sequence == 0,
                payload: amplitude.to_le_bytes().repeat(960),
            };
            for part in 0..2 {
                let mut fragment = [0; 1200];
                let n = encode_native_lan_fragment(&binding, &packet, part, &mut fragment).unwrap();
                tx.send(&mut source, &fragment[..n], deadline()).unwrap();
            }
        }
        assert_eq!(tx.last_opus(), Some(opus));
        for sequence in 0..2 {
            let until = deadline();
            let decoded = loop {
                let bytes = rx
                    .receive(&mut sink, until)
                    .unwrap()
                    .expect("missing audio datagram");
                if let NativeLanReassemblyOutcome::Complete(p) =
                    assembler.push_datagram(&bytes).unwrap()
                {
                    break p;
                }
            };
            assert_eq!(rx.last_opus(), Some(opus));
            assert_eq!(decoded.sequence, sequence);
            assert_eq!(decoded.payload, amplitude.to_le_bytes().repeat(960));
            let pcm: Vec<_> = decoded
                .payload
                .chunks_exact(4)
                .map(|p| {
                    [
                        f32::from(i16::from_le_bytes([p[0], p[1]])) / 32768.0,
                        f32::from(i16::from_le_bytes([p[2], p[3]])) / 32768.0,
                    ]
                })
                .collect();
            assert_eq!(
                input.push(
                    decoded.first_sample_index,
                    &pcm,
                    decoded.source_timestamp_micros
                ),
                InputResult::Accepted
            );
        }
        played.push(controls);
    }
    let mut out = [[0.0; 2]; 240];
    mixer.render(&mut out);
    assert!(
        out.iter()
            .flatten()
            .all(|v| (v - 7168.0 / 32768.0).abs() < 1e-5)
    );
    assert!(played.iter().all(|c| c.played_frames() == 240));
}
