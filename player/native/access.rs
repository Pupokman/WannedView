// Keep emulation-prevention bytes intact. The SPS/PPS have already been
// checked by Avc::new, but validate lengths before building Annex B.
use super::avc;
#[cfg(any(windows, test))]
use super::Index;
pub(super) struct Annex {
    header: Vec<u8>,
    config: Vec<u8>,
    length: usize,
}
impl Annex {
    pub(super) fn new(config: &[u8]) -> Option<Self> {
        if *config.first()? != 1 || config.get(5)? & 31 != 1 {
            return None;
        }
        let mut header = Vec::new();
        let mut p = config.get(6..)?;
        for kind in [7, 8] {
            if kind == 8 {
                if *p.first()? != 1 {
                    return None;
                }
                p = &p[1..];
            }
            let size = u16::from_be_bytes(p.get(..2)?.try_into().ok()?) as usize;
            let nal = p.get(2..2 + size)?;
            if nal.first()? & 31 != kind {
                return None;
            }
            header.extend_from_slice(&[0, 0, 0, 1]);
            header.extend_from_slice(nal);
            p = &p[2 + size..];
        }
        Some(Self {
            header,
            config: config.to_vec(),
            length: (config[4] & 3) as usize + 1,
        })
    }
    pub(super) fn packet(&self, data: &[u8], key: bool, out: &mut Vec<u8>) -> Option<()> {
        out.clear();
        if key {
            out.extend_from_slice(&self.header);
        }
        avc::visit_nals(data, self.length, key, &self.config, |nal| {
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(nal);
        })
    }
}
#[cfg(any(windows, test))]
pub(super) fn time(index: &Index, tick: u64) -> Option<i64> {
    let scale = index.scale as u128;
    ((tick as u128 * 10_000_000 + scale / 2).checked_div(scale)?)
        .try_into()
        .ok()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn headers_and_packets() {
        let cfg = [1, 100, 0, 40, 255, 225, 0, 2, 103, 1, 1, 0, 2, 104, 2];
        for len in 0..cfg.len() {
            assert!(Annex::new(&cfg[..len]).is_none());
        }
        let a = Annex::new(&cfg).unwrap();
        let mut bytes = vec![];
        a.packet(&[0, 0, 0, 5, 101, 0, 0, 3, 1], true, &mut bytes)
            .unwrap();
        assert_eq!(
            bytes,
            [0, 0, 0, 1, 103, 1, 0, 0, 0, 1, 104, 2, 0, 0, 0, 1, 101, 0, 0, 3, 1]
        );
        a.packet(&[0, 0, 0, 1, 65, 0, 0, 0, 1, 65], false, &mut bytes)
            .unwrap();
        assert_eq!(bytes, [0, 0, 0, 1, 65, 0, 0, 0, 1, 65]);
        a.packet(
            &[0, 0, 0, 2, 103, 1, 0, 0, 0, 2, 104, 2, 0, 0, 0, 1, 101],
            true,
            &mut bytes,
        )
        .unwrap();
        for bad in [
            &[0, 0, 0, 2, 103, 9, 0, 0, 0, 1, 101][..],
            &[0, 0, 0, 2, 101][..],
            &[0, 0, 0, 1, 65],
            &[0, 0, 0, 1, 103],
            &[0, 0, 0, 0],
            &[],
        ] {
            assert!(a.packet(bad, true, &mut bytes).is_none());
        }
    }
    #[test]
    fn scale_pts() {
        let i = Index {
            scale: 90000,
            ..Index::default()
        };
        assert_eq!(time(&i, 3003), Some(333667));
        assert_eq!(time(&i, u64::MAX), None);
        assert_eq!(time(&Index::default(), 1), None);
    }
}
