use capyio_edge_kvm::{Event, Held, Lane, clipboard::*, image::*};

#[test]
fn keys_buttons_and_fractional_wheel_have_separate_lanes() {
    for e in [
        Event::Motion(-32768, 32767),
        Event::Wheel(-1, 7),
        Event::Button(4, false),
        Event::Enter(12, 65000),
        Event::Surface(1080, 2400),
        Event::Leave,
    ] {
        assert_eq!(Event::decode(&e.encode(), Lane::Pointer), Some(e));
        assert!(Event::decode(&e.encode(), Lane::Keyboard).is_none());
    }
    let k = Event::Key(0x11d, true);
    assert!(Event::decode(&k.encode(), Lane::Pointer).is_none());
    assert_eq!(Event::decode(&k.encode(), Lane::Keyboard), Some(k));
    for bytes in [&[2, 0, 1][..], &[4, 0, 7, 0, 0], &[1, 0, 0, 0, 1]] {
        assert!(Event::decode(bytes, Lane::Pointer).is_none());
    }
}
#[test]
fn neutral_retries_only_unreleased_keys_on_preemption_or_disconnect() {
    let mut held = Held::default();
    for e in [
        Event::Button(1, true),
        Event::Key(29, true),
        Event::Key(30, true),
        Event::Key(30, false),
    ] {
        held.apply(e, |_| Ok::<_, ()>(())).unwrap();
    }
    let mut released = vec![];
    assert!(
        held.release(|e| {
            released.push(e);
            if e == Event::Button(1, false) {
                Err(())
            } else {
                Ok(())
            }
        })
        .is_err()
    );
    assert_eq!(released, [Event::Button(1, false), Event::Key(29, false)]);
    let mut retry = vec![];
    held.apply(Event::Reset, |e| {
        retry.push(e);
        Ok::<_, ()>(())
    })
    .unwrap();
    assert_eq!(retry, [Event::Button(1, false)]);
    held.release(|_| panic!("already neutral"))
        .unwrap_or_else(|(): ()| unreachable!());
}
#[test]
fn relative_motion_tracks_the_selected_surface_until_focus_returns() {
    let mut p = capyio_edge_kvm::PointerPosition::default();
    assert!(p.project(Event::Motion(1, 0)).is_err());
    assert_eq!(p.project(Event::Surface(1001, 501)).unwrap(), None);
    p.project(Event::Enter(0, 65535)).unwrap();
    assert_eq!(
        p.project(Event::Motion(500, -250)).unwrap(),
        Some(Event::Enter(32767, 32767))
    );
    assert_eq!(
        p.project(Event::Motion(i16::MAX, i16::MIN)).unwrap(),
        Some(Event::Enter(65535, 0))
    );
    p.project(Event::Leave).unwrap();
    assert!(p.project(Event::Button(0, true)).is_err());
}
fn png() -> Vec<u8> {
    let mut out = vec![];
    {
        let mut enc = png::Encoder::new(&mut out, 2, 2);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()
            .unwrap()
            .write_image_data(&[1, 2, 3, 255, 4, 5, 6, 128, 7, 8, 9, 0, 10, 11, 12, 255])
            .unwrap();
    }
    out
}
#[test]
fn image_round_trip_preserves_alpha_and_both_dib_row_orders() {
    let top = png_to_dib(&png()).unwrap();
    assert_eq!(&top[124..128], &[3, 2, 1, 255]);
    let mut bottom = top.clone();
    bottom[8..12].copy_from_slice(&2i32.to_le_bytes());
    bottom[124..].rotate_left(8);
    assert_eq!(png_to_dib(&dib_to_png(&bottom).unwrap()).unwrap(), top);
    bottom[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(dib_to_png(&bottom).is_err());
}
#[test]
fn clipboard_bundle_roundtrip_hash_skip_and_bounds() {
    let item = Clipboard {
        text: Some("漢字\n🙂".into()),
        html: Some("<b>漢字</b>".into()),
        png: Some(png()),
    };
    let bytes = item.encode().unwrap();
    let id = digest(&bytes);
    assert!(
        Incoming::offer(id, bytes.len() as u32, Some(id))
            .unwrap()
            .is_none()
    );
    assert!(Incoming::offer(id, LIMIT as u32 + 1, Some(id)).is_err());
    let mut take = Incoming::offer(id, bytes.len() as u32, None)
        .unwrap()
        .unwrap();
    for chunk in bytes.chunks(8) {
        take.push(chunk).unwrap();
    }
    assert_eq!(take.finish().unwrap(), item);
    let mut bad = Incoming::offer([0; 32], bytes.len() as u32, None)
        .unwrap()
        .unwrap();
    bad.push(&bytes).unwrap();
    assert!(bad.finish().is_err());
    assert!(
        Clipboard {
            text: Some("a".repeat(LIMIT)),
            ..Default::default()
        }
        .encode()
        .is_err()
    );
    let mut truncated = bytes;
    truncated.pop();
    assert!(Clipboard::decode(&truncated).is_err());
}

#[test]
fn clipboard_png_excludes_native_allocation_padding() {
    let mut bytes = png();
    let original = bytes.len();
    bytes.extend_from_slice(&[1, 2, 3, 4, 5]);
    assert_eq!(png_file_length(&bytes), Ok(original));
    bytes.truncate(original - 1);
    assert!(png_file_length(&bytes).is_err());
}
#[test]
fn compressed_4k_clipboard_fits_even_when_its_native_bitmap_exceeds_the_wire_limit() {
    let (width, height) = (3840u32, 2160u32);
    let mut data = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut data, width, height);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(png::BitDepth::One);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&vec![0; (width * height / 8) as usize])
            .unwrap();
    }
    assert!(data.len() < LIMIT);
    let dib = png_to_dib(&data).unwrap();
    assert!(dib.len() > LIMIT);
    assert_eq!(dib.len(), 124 + (width * height * 4) as usize);
}

#[test]
fn padded_24_bit_windows_dib_becomes_opaque_top_down_pixels() {
    let mut dib = vec![0; 40];
    dib[..4].copy_from_slice(&40u32.to_le_bytes());
    dib[4..8].copy_from_slice(&1i32.to_le_bytes());
    dib[8..12].copy_from_slice(&2i32.to_le_bytes());
    dib[12..16].copy_from_slice(&0x0018_0001u32.to_le_bytes());
    dib.extend([10, 20, 30, 99, 40, 50, 60, 88]);
    let out = png_to_dib(&dib_to_png(&dib).unwrap()).unwrap();
    assert_eq!(&out[124..], &[40, 50, 60, 255, 10, 20, 30, 255]);
    dib.pop();
    assert!(dib_to_png(&dib).is_err());
}
