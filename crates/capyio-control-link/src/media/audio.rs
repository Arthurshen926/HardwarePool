use capyio_core::{RouteId, SessionId, StreamId};
/// The CPYA fragment header redundantly contains the authenticated binding.
pub struct AudioPrefix([u8; 60]);
impl AudioPrefix {
    pub fn new(
        session: SessionId,
        route: RouteId,
        stream: StreamId,
        epoch: u64,
    ) -> Result<Self, String> {
        let mut p = [0; 60];
        p[..8].copy_from_slice(b"CPYA\x01\x00\x00\x68");
        p[8..24].copy_from_slice(session.as_uuid().as_bytes());
        p[24..40].copy_from_slice(route.as_uuid().as_bytes());
        p[40..56].copy_from_slice(stream.as_uuid().as_bytes());
        p[56..].copy_from_slice(
            &u32::try_from(epoch)
                .map_err(|_| "invalid audio epoch")?
                .to_be_bytes(),
        );
        Ok(Self(p))
    }
    pub fn compact(&self, b: &[u8]) -> Result<Vec<u8>, String> {
        if !(104..=1200).contains(&b.len())
            || b[..5] != self.0[..5]
            || b[5] > 1
            || b[6..60] != self.0[6..]
        {
            return Err("audio fragment binding mismatch".into());
        }
        let mut out = vec![b[5]];
        out.extend_from_slice(&b[60..]);
        Ok(out)
    }
    pub fn restore(&self, b: &[u8]) -> Result<Vec<u8>, String> {
        if !(45..=1141).contains(&b.len()) || b[0] > 1 {
            return Err("invalid CDP1 audio fragment".into());
        }
        let mut out = self.0.to_vec();
        out[5] = b[0];
        out.extend_from_slice(&b[1..]);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compact_audio_restores_boundary_fragments_and_rejects_cross_route_input() {
        let prefix =
            AudioPrefix::new(SessionId::new(), RouteId::new(), StreamId::new(), 17).unwrap();
        for size in [104, 1200] {
            for flags in [0, 1] {
                let mut wire = vec![0x67; size];
                wire[..60].copy_from_slice(&prefix.0);
                wire[5] = flags;
                let compact = prefix.compact(&wire).unwrap();
                assert!(
                    compact.len() + capyio_transport::OVERHEAD + 8
                        <= capyio_transport::MAX_DATAGRAM
                );
                assert_eq!(prefix.restore(&compact).unwrap(), wire);
                wire[40] ^= 1;
                assert!(prefix.compact(&wire).is_err());
            }
        }
    }
}
