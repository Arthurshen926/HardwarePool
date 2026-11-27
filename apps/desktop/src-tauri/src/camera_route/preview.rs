//! A bounded RGB thumbnail from an independent, read-only NV12 ingress cursor.
use capyio_core::StreamId;
use capyio_windows_camera_share::CameraSharedIngressConsumer;

#[derive(Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Preview {
    active: bool,
    sequence: u64,
    width: usize,
    height: usize,
    data_url: Option<String>,
}

pub(crate) fn snapshot(binding: Option<(StreamId, u64)>) -> Result<Preview, String> {
    let Some((stream, epoch)) = binding else {
        return Ok(Preview::default());
    };
    let mut reader = CameraSharedIngressConsumer::open(stream, epoch).map_err(|e| e.to_string())?;
    let (w, h, _) = reader.mode().dimensions();
    let Some(frame) = reader.try_read_latest().map_err(|e| e.to_string())? else {
        return Ok(Preview {
            active: true,
            ..Default::default()
        });
    };
    let (width, height, bmp) = thumbnail(&frame.payload, w as usize, h as usize);
    Ok(Preview {
        active: true,
        sequence: frame.descriptor.sequence,
        width,
        height,
        data_url: Some(format!("data:image/bmp;base64,{}", base64(&bmp))),
    })
}

// Input dimensions and exact packed NV12 length have already been validated by the reader.
fn thumbnail(frame: &[u8], w: usize, h: usize) -> (usize, usize, Vec<u8>) {
    let width = w.min(320).min((w * 180 / h).max(1));
    let height = (h * width / w).clamp(1, 180);
    let stride = (width * 3).next_multiple_of(4);
    let mut bmp = vec![0; 54 + stride * height];
    let size = bmp.len() as u32;
    bmp[0..2].copy_from_slice(b"BM");
    for (offset, value) in [
        (2, size),
        (10, 54),
        (14, 40),
        (18, width as u32),
        (22, height as u32),
        (34, (stride * height) as u32),
    ] {
        bmp[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    bmp[26] = 1;
    bmp[28] = 24;
    for y in 0..height {
        let sy = (2 * y + 1) * h / (2 * height);
        for x in 0..width {
            let sx = (2 * x + 1) * w / (2 * width);
            let uv = w * h + (sy / 2) * w + (sx & !1);
            let luma = 298 * (i32::from(frame[sy * w + sx]) - 16);
            let u = i32::from(frame[uv]) - 128;
            let v = i32::from(frame[uv + 1]) - 128;
            let rgb = [luma + 541 * u, luma - 55 * u - 136 * v, luma + 459 * v];
            let pixel = 54 + (height - 1 - y) * stride + 3 * x;
            bmp[pixel..pixel + 3]
                .copy_from_slice(&rgb.map(|c| ((c + 128) >> 8).clamp(0, 255) as u8));
        }
    }
    (width, height, bmp)
}

fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let bits = u32::from_be_bytes([
            0,
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ]);
        for (index, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            out.push(if index > chunk.len() {
                '='
            } else {
                ABC[((bits >> shift) & 63) as usize] as char
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_bmp_preserves_chroma_orientation_and_padding() {
        let (w, h) = (640, 480);
        let mut frame = vec![128; w * h * 3 / 2];
        frame[..w * h / 2].fill(235);
        frame[w * h / 2..w * h].fill(16);
        let (width, height, bmp) = thumbnail(&frame, w, h);
        assert_eq!((width, height), (240, 180));
        assert_eq!(&bmp[..2], b"BM");
        for (offset, expected) in [(2, bmp.len()), (10, 54), (18, width), (22, height)] {
            assert_eq!(
                u32::from_le_bytes(bmp[offset..offset + 4].try_into().unwrap()) as usize,
                expected
            );
        }
        assert_eq!(&bmp[26..30], &[1, 0, 24, 0]);
        assert_eq!(&bmp[54..57], &[0; 3]);
        assert_eq!(&bmp[bmp.len() - 3..], &[255; 3]);
        let (_, _, color) = thumbnail(&[90, 90, 90, 90, 128, 240], 2, 2);
        assert!(color[56] > color[54]);
        assert_eq!(color.len(), 70);
        assert_eq!(base64(b"B"), "Qg==");
        assert_eq!(base64(b"BM"), "Qk0=");
    }
    #[test]
    fn inactive_has_no_frame() {
        let dto = serde_json::to_value(snapshot(None).unwrap()).unwrap();
        assert_eq!(
            dto,
            serde_json::json!({"active":false,"sequence":0,"width":0,"height":0,"dataUrl":null})
        );
    }
}
