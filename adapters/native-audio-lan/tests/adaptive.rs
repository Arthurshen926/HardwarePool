use capyio_audio::{AudioMediaPacket, codec::OpusBlockCodec};
use capyio_native_audio_lan::{
    adaptive::{AdaptiveAudio, Unit},
    decode_native_lan_fragment, encode_native_lan_fragment, speaker_lab_binding,
};

// Deterministic host codec for constant PCM blocks. Exercises packetization and recovery.
struct ConstantCodec(bool);
impl OpusBlockCodec for ConstantCodec {
    fn transform(&mut self, input: &[u8], out: &mut [u8], _: u64) -> Option<usize> {
        if self.0 && input.len() == 3840 {
            out[..2].copy_from_slice(&[input[0], input[1920]]);
            Some(2)
        } else if !self.0 && input.len() == 2 {
            out[..1920].fill(input[0]);
            out[1920..3840].fill(input[1]);
            Some(3840)
        } else {
            None
        }
    }
}
fn send(sender: &mut AdaptiveAudio, i: u64, lossy: bool) -> Vec<Unit> {
    let b = speaker_lab_binding();
    let p = AudioMediaPacket {
        stream_id: b.stream_id,
        stream_epoch: b.stream_epoch,
        first_sample_index: i * 480,
        sequence: i,
        source_timestamp_micros: i * 10000,
        sample_count: 480,
        discontinuity: i == 0,
        payload: vec![i as u8; 1920],
    };
    let mut result = vec![];
    for j in 0..2 {
        let mut wire = [0; 1200];
        let n = encode_native_lan_fragment(&b, &p, j, &mut wire).unwrap();
        result.extend(sender.send(&wire[..n], lossy).unwrap());
    }
    result
}
#[test]
fn adaptive_pair_recovers_a_lost_unit_then_returns_to_exact_pcm() {
    let b = speaker_lab_binding();
    let mut tx = AdaptiveAudio::new(b.clone(), Box::new(ConstantCodec(true))).unwrap();
    let mut rx = AdaptiveAudio::new(b, Box::new(ConstantCodec(false))).unwrap();
    let mut first = Vec::new();
    for i in 0..4 {
        for unit in send(&mut tx, i, true) {
            let Unit::Encoded(unit) = unit else {
                panic!("expected compressed audio")
            };
            if i == 1 {
                first = unit;
                continue;
            } // drop first access unit
            let wire = rx.receive(&unit).unwrap();
            assert_eq!(wire.len(), 8);
            for (n, v) in wire.iter().enumerate() {
                let p = decode_native_lan_fragment(v).unwrap();
                let seq = (n / 2) as u64;
                assert_eq!(
                    (p.sequence, p.first_sample_index, p.source_timestamp_micros),
                    (seq, 480 * seq, 10_000 * seq)
                );
                assert!(p.payload.iter().all(|&b| b == seq as u8));
            }
            assert!(rx.receive(&unit).unwrap().is_empty());
        }
    }
    assert!(rx.receive(&first).unwrap().is_empty());
    assert!(rx.receive(&[2, 0, 0]).is_err());
    assert!(send(&mut tx, 4, true).is_empty());
    let pcm = send(&mut tx, 5, false);
    assert_eq!(pcm.len(), 4);
    for (i, u) in pcm.into_iter().enumerate() {
        let Unit::Pcm(bytes) = u else {
            panic!("expected lossless PCM")
        };
        let p = decode_native_lan_fragment(&bytes).unwrap();
        assert_eq!(p.sequence, 4 + (i / 2) as u64);
        assert!(p.payload.iter().all(|b| *b == p.sequence as u8));
    }
}

#[test]
fn repeated_decoder_failure_requests_pcm_on_the_existing_binding() {
    let b = speaker_lab_binding();
    let mut sender = AdaptiveAudio::new(b.clone(), Box::new(ConstantCodec(true))).unwrap();
    // The injected transform rejects compressed input, as a failed platform decoder would.
    let mut sink = AdaptiveAudio::new(b, Box::new(ConstantCodec(true))).unwrap();
    for i in 0..6 {
        for unit in send(&mut sender, i, true) {
            let Unit::Encoded(bytes) = unit else {
                panic!("expected Opus")
            };
            assert!(sink.receive(&bytes).unwrap().is_empty());
        }
    }
    assert!(sink.needs_pcm());
    assert!(
        send(&mut sender, 6, false)
            .iter()
            .all(|unit| matches!(unit, Unit::Pcm(_)))
    );
}

struct SizedEncoder(usize);
impl OpusBlockCodec for SizedEncoder {
    fn transform(&mut self, _: &[u8], out: &mut [u8], _: u64) -> Option<usize> {
        out.get_mut(..self.0)?.fill(0x91);
        Some(self.0)
    }
}

#[test]
fn hifi_opus_keeps_each_encrypted_datagram_within_mtu_and_drops_oversize_fec() {
    for (size, redundant) in [
        (480, true),
        (496, true),
        (497, false),
        (640, false),
        (960, false),
    ] {
        let mut tx =
            AdaptiveAudio::with_hifi(speaker_lab_binding(), Box::new(SizedEncoder(size)), true)
                .unwrap();
        assert!(send(&mut tx, 0, true).is_empty());
        assert_eq!(send(&mut tx, 1, true).len(), 1);
        assert!(send(&mut tx, 2, true).is_empty());
        let record = send(&mut tx, 3, true).pop().unwrap();
        let Unit::Encoded(body) = record else {
            panic!("expected Opus");
        };
        assert_eq!(body.len(), 1 + (35 + size) * (1 + usize::from(redundant)));
        assert!(body.len() + 56 <= 1120);
    }
}

#[test]
fn legacy_peer_never_receives_a_hifi_sized_access_unit() {
    let mut tx = AdaptiveAudio::new(speaker_lab_binding(), Box::new(SizedEncoder(640))).unwrap();
    assert!(send(&mut tx, 0, true).is_empty());
    let fallback = send(&mut tx, 1, true);
    assert_eq!(fallback.len(), 4);
    assert!(fallback.iter().all(|unit| matches!(unit, Unit::Pcm(_))));
}
