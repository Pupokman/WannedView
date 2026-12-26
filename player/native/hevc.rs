// Convert ISO/IEC 14496-15 HEVC configuration and length-delimited samples
// into Annex B for the NVDEC parser. Never pass an unchecked length to a driver.
#[derive(Clone)]
pub(super) struct Config {
    pub(super) length: usize,
    pub(super) prefix: Vec<u8>,
}
impl Config {
    pub fn from_hvcc(data: &[u8]) -> Option<Self> {
        if data.len() < 23 || data[0] != 1 || data.len() > 1 << 20 {
            return None;
        }
        let length = (data[21] & 3) as usize + 1;
        let mut prefix = vec![];
        let mut rest = &data[23..];
        for _ in 0..data[22] {
            let count = u16::from_be_bytes(rest.get(1..3)?.try_into().ok()?);
            rest = &rest[3..];
            for _ in 0..count {
                let size = u16::from_be_bytes(rest.get(..2)?.try_into().ok()?) as usize;
                let nal = rest.get(2..2 + size)?;
                if nal.len() < 2 {
                    return None;
                }
                if matches!((nal[0] >> 1) & 63, 32..=34) {
                    prefix.extend_from_slice(&[0, 0, 0, 1]);
                    prefix.extend_from_slice(nal)
                }
                rest = &rest[2 + size..];
            }
        }
        Some(Self { length, prefix })
    }
    pub fn packet(&self, mut bytes: &[u8], key: bool, out: &mut Vec<u8>) -> Option<()> {
        out.clear();
        if key {
            out.extend_from_slice(&self.prefix)
        }
        if bytes.is_empty() {
            return None;
        }
        while !bytes.is_empty() {
            let len = bytes
                .get(..self.length)?
                .iter()
                .fold(0usize, |a, b| (a << 8) | *b as usize);
            let end = self.length.checked_add(len)?;
            let nal = bytes.get(self.length..end)?;
            if len < 2
                || nal[0] & 128 != 0
                || nal[1] & 7 == 0
                || out.len() + 4 + len > super::MAX_PACKET
            {
                return None;
            }
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(nal);
            bytes = &bytes[end..]
        }
        Some(())
    }
}
#[test]
fn rejects_truncated_nals() {
    let mut config = [0; 23];
    config[0] = 1;
    config[21] = 3;
    let mut dst = vec![];
    let c = Config::from_hvcc(&config).unwrap();
    assert!(c.packet(&[0, 0, 0, 4, 1, 1], true, &mut dst).is_none());
    c.packet(&[0, 0, 0, 2, 0x26, 1], true, &mut dst).unwrap();
    assert_eq!(dst, [0, 0, 0, 1, 0x26, 1]);
}
