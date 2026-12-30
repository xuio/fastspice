//! Sound files, RIFF/WAVE: the samples a `wavefile=` source plays and the file a `.wave`
//! card writes. From the public description of the format; scaling as LTspice 17.2.4 (black-box
//! probes).
//!
//! | bits | read | written |
//! |---|---|---|
//! | 8 | (code - 128) / 127 | 128 + round(127 v) |
//! | 16 | code / 2^15 | round(32767 v) |
//! | 24, 32 | code / 2^23, code / 2^31 | the 32-bit code trunc((2^31 - 1) v), cut to its upper bits |
//! | others | as the next of these sizes | the same, its lower bits 0 |
//! | 32 float | as it is | - |
//!
//! No size of a header is believed: every read is inside the bytes of the file, and a size that
//! does not fit them is an error with its place.

use std::sync::Arc;

/// Which channel of a sound file a source plays.
#[derive(Clone, Debug, PartialEq)]
pub struct Samples {
    pub pcm: Arc<Pcm>,
    pub chan: usize,
}

/// A sound file. The samples stay the bytes of the file: ten minutes of stereo with 16 bits need
/// 106 MB here, as points of a PWL they would need 850 MB.
#[derive(Clone, PartialEq)]
pub struct Pcm {
    bytes: Vec<u8>,
    /// Where the samples start.
    data: usize,
    frames: usize,
    channels: usize,
    /// Bytes of one sample.
    width: usize,
    float: bool,
    rate: f64,
}

impl std::fmt::Debug for Pcm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Pcm({} x {} at {} Hz)",
            self.channels, self.frames, self.rate
        )
    }
}

impl Pcm {
    /// Reads a file. The error says where.
    pub fn read(bytes: Vec<u8>) -> Result<Pcm, String> {
        let len = bytes.len();
        let tag = |at: usize| bytes.get(at..at + 4);
        let u16_at = |at: usize| Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
        let u32_at = |at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
        if tag(0) != Some(b"RIFF") || tag(8) != Some(b"WAVE") {
            return Err("byte 0: this is no RIFF/WAVE file".into());
        }
        // (coding, channels, rate, bytes of a sample)
        let mut fmt: Option<(u16, usize, f64, usize)> = None;
        let mut at = 12;
        loop {
            let (Some(id), Some(size)) = (tag(at), u32_at(at + 4)) else {
                let what = if fmt.is_some() { "data" } else { "fmt" };
                return Err(format!(
                    "byte {at}: the file ends before its \"{what}\" part (cut off?)"
                ));
            };
            let (from, size) = (at + 8, size as usize);
            if size > len - from {
                return Err(format!(
                    "byte {}: {size} bytes announced, {} are there (cut off?)",
                    at + 4,
                    len - from
                ));
            }
            match id {
                b"fmt " => fmt = Some(format_of(from, size, &u16_at, &u32_at)?),
                b"data" => {
                    let Some((code, channels, rate, width)) = fmt else {
                        return Err(format!("byte {at}: samples before the \"fmt\" part"));
                    };
                    if size == 0 {
                        return Err(format!("byte {}: no samples", at + 4));
                    }
                    let frame = channels * width;
                    if size % frame != 0 {
                        return Err(format!(
                            "byte {}: the last sample is cut off ({frame} bytes each)",
                            from + size - size % frame
                        ));
                    }
                    let p = Pcm {
                        data: from,
                        frames: size / frame,
                        channels,
                        width,
                        float: code == 3,
                        rate,
                        bytes,
                    };
                    if p.float
                        && let Some(k) = (0..p.frames * channels).find(|&k| !p.code(k).is_finite())
                    {
                        return Err(format!("byte {}: not a number", from + k * width));
                    }
                    return Ok(p);
                }
                _ => {}
            }
            // parts begin at even places
            at = from + size + size % 2;
        }
    }

    pub fn frames(&self) -> usize {
        self.frames
    }
    pub fn channels(&self) -> usize {
        self.channels
    }
    /// Samples per second.
    pub fn rate(&self) -> f64 {
        self.rate
    }
    /// FNV-1a of the file, for the hash of a circuit.
    pub fn sum(&self) -> u64 {
        crate::hash::fnv1a(&self.bytes)
    }

    /// Sample `k` of the file, all channels counted.
    fn code(&self, k: usize) -> f64 {
        let at = self.data + k * self.width;
        match self.bytes[at..at + self.width] {
            [b] => (f64::from(b) - 128.0) / 127.0,
            [a, b] => f64::from(i16::from_le_bytes([a, b])) / 32768.0,
            [a, b, c] => f64::from(i32::from_le_bytes([0, a, b, c]) >> 8) / 8_388_608.0,
            [a, b, c, d] if self.float => f64::from(f32::from_le_bytes([a, b, c, d])),
            [a, b, c, d] => f64::from(i32::from_le_bytes([a, b, c, d])) / 2_147_483_648.0,
            _ => 0.0,
        }
    }
}

type At<'a, T> = &'a dyn Fn(usize) -> Option<T>;

/// The `fmt` part of `size` bytes at `at`: coding (1: numbers, 3: float), channels, rate, bytes of
/// a sample.
fn format_of(
    at: usize,
    size: usize,
    u16_at: At<u16>,
    u32_at: At<u32>,
) -> Result<(u16, usize, f64, usize), String> {
    let short = || format!("byte {at}: the \"fmt\" part is too short");
    if size < 16 {
        return Err(short());
    }
    let get = |k: usize| u16_at(at + k).ok_or_else(short);
    let (mut code, channels, align, bits) = (get(0)?, get(2)?, get(12)?, get(14)?);
    let rate = u32_at(at + 4).ok_or_else(short)?;
    if code == 0xfffe {
        // the longer form names the coding further on
        if size < 26 {
            return Err(short());
        }
        code = get(24)?;
    }
    match (code, bits) {
        (1, 1..=32) | (3, 32) => {}
        (1 | 3, _) => {
            return Err(format!(
                "byte {}: {bits} bits{} are not supported (8, 16, 24, 32 or 32 float are)",
                at + 14,
                if code == 3 { " float" } else { "" }
            ));
        }
        _ => {
            return Err(format!(
                "byte {at}: coding {code} is not supported, only plain samples (PCM) are"
            ));
        }
    }
    let width = usize::from(bits).div_ceil(8);
    if channels == 0 {
        return Err(format!("byte {}: 0 channels", at + 2));
    }
    if rate == 0 {
        return Err(format!("byte {}: 0 samples per second", at + 4));
    }
    if usize::from(align) != usize::from(channels) * width {
        return Err(format!(
            "byte {}: {align} bytes for {channels} channels with {bits} bits",
            at + 12
        ));
    }
    Ok((code, channels.into(), rate.into(), width))
}

impl Samples {
    /// Time of sample `k`.
    pub fn time(&self, k: usize) -> f64 {
        k as f64 / self.pcm.rate
    }

    /// Sample `k`.
    pub fn sample(&self, k: usize) -> f64 {
        self.pcm.code(k * self.pcm.channels + self.chan)
    }

    /// Straight lines between the samples; before the first and after the last their values.
    pub fn value(&self, t: f64) -> f64 {
        let last = self.pcm.frames - 1;
        if t <= 0.0 || t.is_nan() {
            return self.sample(0);
        }
        if t >= self.time(last) {
            return self.sample(last);
        }
        // the last sample at or before `t`: the product may be off by its rounding
        let mut k = (t * self.pcm.rate) as usize;
        if k >= last {
            k = last - 1;
        }
        while k > 0 && self.time(k) > t {
            k -= 1;
        }
        while k + 1 < last && self.time(k + 1) <= t {
            k += 1;
        }
        let (t0, v0) = (self.time(k), self.sample(k));
        v0 + (t - t0) * ((self.sample(k + 1) - v0) / (self.time(k + 1) - t0))
    }

    /// The largest magnitude.
    pub fn peak(&self) -> f64 {
        (0..self.pcm.frames).fold(0.0, |m, k| {
            let v = self.sample(k).abs();
            if v > m { v } else { m }
        })
    }
}

/// Makes a file sample by sample.
#[derive(Clone, Debug)]
pub struct PcmWriter {
    bytes: Vec<u8>,
    bits: u32,
    /// Samples beyond ±1, which the file cannot hold, and the largest magnitude.
    pub clipped: usize,
    pub peak: f64,
}

/// Bytes before the samples.
const HEAD: usize = 44;

impl PcmWriter {
    /// `bits`: 1 to 32.
    pub fn new(channels: u16, rate: u32, bits: u32) -> PcmWriter {
        let align = u32::from(channels) * bits.div_ceil(8);
        let mut b = Vec::with_capacity(HEAD);
        b.extend(b"RIFF\0\0\0\0WAVEfmt ");
        b.extend(16u32.to_le_bytes());
        b.extend(1u16.to_le_bytes());
        b.extend(channels.to_le_bytes());
        b.extend(rate.to_le_bytes());
        b.extend(rate.wrapping_mul(align).to_le_bytes());
        b.extend((align as u16).to_le_bytes());
        b.extend((bits as u16).to_le_bytes());
        b.extend(b"data\0\0\0\0");
        PcmWriter {
            bytes: b,
            bits,
            clipped: 0,
            peak: 0.0,
        }
    }

    pub fn push(&mut self, v: f64) {
        let m = v.abs();
        if m > self.peak || m.is_nan() {
            self.peak = m;
        }
        if m > 1.0 || m.is_nan() {
            self.clipped += 1;
        }
        // (a NaN counts as clipped and is written as 0)
        let v = if v > 1.0 {
            1.0
        } else if v < -1.0 {
            -1.0
        } else if v.is_nan() {
            0.0
        } else {
            v
        };
        // the code of the whole bytes, its unused lower bits 0
        let free = self.bits.div_ceil(8) * 8 - self.bits;
        match self.bits.div_ceil(8) {
            1 => {
                let c = (128.0 + (127.0 * v).round()) as u8;
                self.bytes.push(c >> free << free);
            }
            2 => {
                let c = (32767.0 * v).round() as i16;
                self.bytes.extend((c >> free << free).to_le_bytes());
            }
            width => {
                let free = 32 - self.bits;
                let c = (2_147_483_647.0 * v) as i32 >> free << free;
                self.bytes.extend(&c.to_le_bytes()[4 - width as usize..]);
            }
        }
    }

    /// Drops the samples so far.
    pub fn clear(&mut self) {
        self.bytes.truncate(HEAD);
        (self.clipped, self.peak) = (0, 0.0);
    }

    /// The finished file.
    pub fn finish(mut self) -> Vec<u8> {
        let n = self.bytes.len();
        self.bytes[4..8].copy_from_slice(&((n - 8) as u32).to_le_bytes());
        self.bytes[HEAD - 4..HEAD].copy_from_slice(&((n - HEAD) as u32).to_le_bytes());
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file with the parts `parts` behind the head.
    fn riff(parts: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let mut b = b"RIFF\0\0\0\0WAVE".to_vec();
        for (id, d) in parts {
            b.extend(*id);
            b.extend((d.len() as u32).to_le_bytes());
            b.extend(*d);
            if d.len() % 2 == 1 {
                b.push(0);
            }
        }
        b
    }
    fn fmt(code: u16, ch: u16, rate: u32, bits: u16) -> Vec<u8> {
        let align = ch * bits.div_ceil(8);
        let mut b = vec![];
        b.extend(code.to_le_bytes());
        b.extend(ch.to_le_bytes());
        b.extend(rate.to_le_bytes());
        b.extend((rate * u32::from(align)).to_le_bytes());
        b.extend(align.to_le_bytes());
        b.extend(bits.to_le_bytes());
        b
    }
    fn all(b: Vec<u8>) -> Vec<f64> {
        let p = Pcm::read(b).unwrap();
        (0..p.frames * p.channels).map(|k| p.code(k)).collect()
    }

    #[test]
    fn every_coding_has_its_scale() {
        let f = |code, bits, d: &[u8]| {
            all(riff(&[
                (b"LIST", b"abc"),
                (b"fmt ", &fmt(code, 1, 8000, bits)),
                (b"data", d),
            ]))
        };
        assert_eq!(f(1, 8, &[128, 0, 255]), [0.0, -128.0 / 127.0, 1.0]);
        assert_eq!(f(1, 16, &[0, 0x40, 0, 0x80]), [0.5, -1.0]);
        assert_eq!(f(1, 24, &[0, 0, 0x40, 0, 0, 0x80]), [0.5, -1.0]);
        assert_eq!(f(1, 32, &[0, 0, 0, 0x40, 0, 0, 0, 0x80]), [0.5, -1.0]);
        assert_eq!(f(3, 32, &2.5f32.to_le_bytes()), [2.5]);
        // the longer form of the fmt part
        let mut x = fmt(0xfffe, 1, 8000, 32);
        x.extend([22, 0, 32, 0, 4, 0, 0, 0, 3, 0, 0, 0, 0, 0, 16, 0]);
        x.extend([128, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71]);
        let b = riff(&[(b"fmt ", &x), (b"data", &(-0.5f32).to_le_bytes())]);
        assert_eq!(all(b), [-0.5]);
    }

    /// Every way to cut or change a file ends in a message, never in a wrong read.
    #[test]
    fn a_damaged_file_says_where() {
        let good = riff(&[
            (b"fmt ", &fmt(1, 2, 8000, 16)),
            (b"data", &[1, 2, 3, 4, 5, 6, 7, 8]),
        ]);
        assert_eq!(Pcm::read(good.clone()).unwrap().frames(), 2);
        for n in 0..good.len() {
            let e = Pcm::read(good[..n].to_vec()).unwrap_err();
            assert!(e.starts_with("byte "), "{n}: {e}");
        }
        for k in 0..good.len() {
            for v in [0, 1, 3, 127, 255] {
                let mut b = good.clone();
                b[k] = v;
                if let Ok(p) = Pcm::read(b) {
                    let s = Samples {
                        chan: p.channels() - 1,
                        pcm: Arc::new(p),
                    };
                    s.value(1e-4);
                    s.peak();
                }
            }
        }
        let e = |at: usize, v: &[u8]| {
            let mut b = good.clone();
            b[at..at + v.len()].copy_from_slice(v);
            Pcm::read(b).unwrap_err()
        };
        assert_eq!(e(0, b"RIFX"), "byte 0: this is no RIFF/WAVE file");
        assert_eq!(e(22, &[0, 0]), "byte 22: 0 channels");
        assert_eq!(e(24, &[0, 0]), "byte 24: 0 samples per second");
        assert_eq!(
            e(40, &[255, 255, 255, 255]),
            "byte 40: 4294967295 bytes announced, 8 are there (cut off?)"
        );
        assert_eq!(
            e(40, &[6]),
            "byte 48: the last sample is cut off (4 bytes each)"
        );
        assert!(e(20, &[6]).starts_with("byte 20: coding 6"));
        assert!(e(34, &[64]).starts_with("byte 34: 64 bits"));
        let nan = riff(&[
            (b"fmt ", &fmt(3, 1, 8000, 32)),
            (b"data", &f32::NAN.to_le_bytes()),
        ]);
        assert_eq!(Pcm::read(nan).unwrap_err(), "byte 44: not a number");
    }

    #[test]
    fn straight_lines_between_the_samples() {
        let d: Vec<u8> = ([0i16, 100, 16384, -100, -32768, 7].iter())
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let b = riff(&[(b"fmt ", &fmt(1, 2, 3, 16)), (b"data", &d)]);
        let pcm = Arc::new(Pcm::read(b).unwrap());
        let s = |chan| Samples {
            pcm: pcm.clone(),
            chan,
        };
        assert_eq!(s(0).value(-1.0), 0.0);
        assert_eq!(s(0).value(1.0 / 3.0), 0.5);
        assert!((s(0).value(0.5) + 0.25).abs() < 1e-15);
        assert_eq!(s(0).value(9.0), -1.0);
        assert_eq!(s(1).value(1.0 / 3.0), -100.0 / 32768.0);
        assert_eq!(s(0).peak(), 1.0);
        // every sample at its own time, also where rate * time is rounded
        let d: Vec<u8> = (0..5000i16).flat_map(i16::to_le_bytes).collect();
        let b = riff(&[(b"fmt ", &fmt(1, 1, 44100, 16)), (b"data", &d)]);
        let s = Samples {
            pcm: Arc::new(Pcm::read(b).unwrap()),
            chan: 0,
        };
        for k in 0..5000 {
            assert_eq!(s.value(s.time(k)), k as f64 / 32768.0, "{k}");
        }
    }

    /// The codes of LTspice 17.2.4 for ±1, ±0.5 and values beyond.
    #[test]
    fn written_codes() {
        let f = |bits, v: &[f64]| {
            let mut w = PcmWriter::new(1, 8000, bits);
            v.iter().for_each(|&v| w.push(v));
            let c = w.clipped;
            let b = w.finish();
            assert_eq!(
                b.len() as u32 - 8,
                u32::from_le_bytes(b[4..8].try_into().unwrap())
            );
            (b[44..].to_vec(), c)
        };
        assert_eq!(
            f(8, &[0.0, 1.0, -1.0, 0.5, 3.0]),
            (vec![128, 255, 1, 192, 255], 1)
        );
        assert_eq!(
            f(16, &[1.0, -1.0, -2.0]),
            (vec![255, 127, 1, 128, 1, 128], 1)
        );
        assert_eq!(f(32, &[0.5]).0, (i32::MAX / 2).to_le_bytes());
        assert_eq!(f(24, &[0.5]).0, [0xff, 0xff, 0x3f]);
        // -0.9297: 16 bits have the code -30464, 7 bits of -0.9897 have 2
        assert_eq!(f(12, &[-0.9297]).0, (-30464i16).to_le_bytes());
        assert_eq!(f(9, &[-0.9297]).0, (-30464i16).to_le_bytes());
        assert_eq!(f(7, &[-0.9897]).0, [2]);
        assert_eq!(f(4, &[0.7503]).0, [208]);
        assert_eq!(f(16, &[f64::NAN]), (vec![0, 0], 1));
    }
}
