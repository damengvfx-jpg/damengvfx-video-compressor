//! Pads AAC frames with standard fill elements (ID_FIL) so a stream's measured
//! bitrate lands exactly on target. Decoders skip fill data, so the decoded audio
//! is bit-identical to the unpadded stream.
use anyhow::{bail, Result};

const ID_FIL: u32 = 6;
const ID_END: u32 = 7;
const MAX_FILL: usize = 14 + 255;
const MAX_FRAME: usize = 1536;

struct Bits {
    buf: Vec<u8>,
    n: usize,
}

impl Bits {
    fn put(&mut self, v: u32, len: u32) {
        for i in (0..len).rev() {
            if self.n % 8 == 0 {
                self.buf.push(0);
            }
            if (v >> i) & 1 == 1 {
                let last = self.buf.len() - 1;
                self.buf[last] |= 0x80 >> (self.n % 8);
            }
            self.n += 1;
        }
    }
}

fn fill_bits(cnt: usize) -> usize {
    if cnt < 15 { 7 + 8 * cnt } else { 15 + 8 * cnt }
}

/// Rewrites one raw_data_block to exactly `want` bytes, or None if not reachable.
fn pad_block(raw: &[u8], want: usize) -> Option<Vec<u8>> {
    let i = raw.iter().rposition(|&b| b != 0)?;
    let end_last = i * 8 + 7 - raw[i].trailing_zeros() as usize;
    let p = end_last.checked_sub(2)?;
    let mut budget = (want * 8).checked_sub(p + 3)?;
    if budget < 7 {
        return None;
    }
    let mut w = Bits { buf: raw[..p / 8].to_vec(), n: p / 8 * 8 };
    for k in 0..p % 8 {
        w.put(((raw[p / 8] >> (7 - k)) & 1) as u32, 1);
    }
    if (0..3).any(|k| (raw[(p + k) / 8] >> (7 - (p + k) % 8)) & 1 == 0) {
        return None;
    }
    while budget >= 7 {
        let cnt = if budget >= fill_bits(15) { ((budget - 15) / 8).min(MAX_FILL) } else { ((budget - 7) / 8).min(14) };
        budget -= fill_bits(cnt);
        w.put(ID_FIL, 3);
        if cnt < 15 {
            w.put(cnt as u32, 4);
        } else {
            w.put(15, 4);
            w.put((cnt - 14) as u32, 8);
        }
        if cnt > 0 {
            w.put(0, 8); // EXT_FILL + fill_nibble
            for _ in 1..cnt {
                w.put(0xA5, 8);
            }
        }
    }
    w.put(ID_END, 3);
    (w.buf.len() == want).then_some(w.buf)
}

pub struct Padded {
    pub data: Vec<u8>,
    pub frames: usize,
    /// Payload bytes (excluding ADTS headers) before padding.
    pub raw_bytes: usize,
}

fn frames(data: &[u8]) -> Result<Vec<(usize, usize)>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 7 <= data.len() {
        let h = &data[i..];
        if h[0] != 0xFF || h[1] & 0xF6 != 0xF0 {
            bail!("ADTS 同步字错误 @{i}");
        }
        if h[1] & 1 == 0 || h[6] & 3 != 0 {
            bail!("不支持的 ADTS 帧格式");
        }
        let len = ((h[3] as usize & 3) << 11) | ((h[4] as usize) << 3) | (h[5] as usize >> 5);
        if len < 7 || i + len > data.len() {
            bail!("ADTS 帧长度错误 @{i}");
        }
        out.push((i, len));
        i += len;
    }
    Ok(out)
}

/// Payload bytes of an ADTS stream and its frame count.
pub fn measure(data: &[u8]) -> Result<(usize, usize)> {
    let f = frames(data)?;
    Ok((f.iter().map(|(_, l)| l - 7).sum(), f.len()))
}

/// Pads every frame so cumulative payload tracks `bytes_per_frame` exactly.
pub fn pad_adts(data: &[u8], bytes_per_frame: f64) -> Result<Padded> {
    let f = frames(data)?;
    let mut out = Vec::with_capacity((bytes_per_frame as usize + 8) * f.len());
    let (mut sum, mut raw_bytes) = (0usize, 0usize);
    for (k, &(i, len)) in f.iter().enumerate() {
        let raw = &data[i + 7..i + len];
        raw_bytes += raw.len();
        let goal = ((k + 1) as f64 * bytes_per_frame).round() as usize;
        let want = goal.saturating_sub(sum).min(MAX_FRAME);
        let block = if want > raw.len() { pad_block(raw, want).unwrap_or_else(|| raw.to_vec()) } else { raw.to_vec() };
        let n = block.len() + 7;
        let mut h = data[i..i + 7].to_vec();
        h[3] = (h[3] & !3) | ((n >> 11) & 3) as u8;
        h[4] = (n >> 3) as u8;
        h[5] = (h[5] & 0x1F) | ((n & 7) << 5) as u8;
        out.extend_from_slice(&h);
        out.extend_from_slice(&block);
        sum += block.len();
    }
    Ok(Padded { data: out, frames: f.len(), raw_bytes })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pads_to_every_size() {
        // A fake block: some payload bits then END (111) and zero alignment.
        let raw = [0b1011_0010, 0b0110_1111, 0b0000_0000];
        let raw = &raw[..2];
        for want in 3..700 {
            if let Some(b) = pad_block(raw, want) {
                assert_eq!(b.len(), want);
                assert_eq!(&b[..1], &raw[..1]);
            } else {
                assert!(want < 3, "unreachable {want}");
            }
        }
    }
}
