//! Binary frames: `[kind: u8][time: f64][seq: u32][JPEG]`, big endian.

pub const HEADER_BYTES: usize = 13;
pub const SCREEN_FRAME: u8 = 1;

pub fn encode(time: f64, seq: u32, jpeg: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_BYTES + jpeg.len());
    out.push(SCREEN_FRAME);
    out.extend_from_slice(&time.to_be_bytes());
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(jpeg);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_brains_struct_layout() {
        // struct.pack(">BdI", 1, 0.5, 17) in Python
        assert_eq!(
            &encode(0.5, 17, b"jpeg")[..13],
            &[1, 0x3f, 0xe0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 17]
        );
    }
}
