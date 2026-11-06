//! TEST-ONLY FSRS-1 encoder ("Raw stream FSRS-1"), written from the spec to feed the
//! reader's and fs-rawcmp's tests until the real writer ([`crate::rawstream`]) emits FSRS-1.
//! Not part of any build but tests: included with `#[path]` by `rawstream_read_tests.rs` and
//! by fs-wavecmp's `rawcmp_tests.rs`, so it uses std only. It re-frames a complete file raw:
//! the header with `No. Points: stream`, the records in `ROWS` blocks, `STEP` per point.
#![allow(dead_code)]

/// UTF-16LE bytes of `s`.
pub fn u16le(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

fn find_even(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    let mut p = from;
    while p + needle.len() <= hay.len() {
        if &hay[p..p + needle.len()] == needle {
            return Some(p);
        }
        p += 2;
    }
    None
}

/// A frame: tag, flags, payload length, payload.
pub fn frame(tag: &[u8; 4], flags: u32, payload: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(16 + payload.len());
    f.extend_from_slice(tag);
    f.extend_from_slice(&flags.to_le_bytes());
    f.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    f.extend_from_slice(payload);
    f
}

/// The preamble of a stream of version `major.minor`.
pub fn preamble(major: u16, minor: u16) -> Vec<u8> {
    let mut p = b"FSRSTRM\0".to_vec();
    p.extend_from_slice(&major.to_le_bytes());
    p.extend_from_slice(&minor.to_le_bytes());
    p.extend_from_slice(&0u32.to_le_bytes());
    p
}

/// Builds a stream frame by frame, keeping the counts `END` needs.
pub struct Builder {
    pub out: Vec<u8>,
    pub frames: u64,
    pub rows: u64,
    pub steps: u64,
    pub rec: usize,
    /// HEAD fields as written (tests may corrupt them before `head`).
    pub nvars: u32,
    pub form: u8,
    pub header: Vec<u8>,
}

impl Builder {
    /// A builder for the file raw `file` with `total_rows` records; returns it with the
    /// records' bytes. Nothing is written yet: call [`Builder::head`].
    pub fn from_file_raw(file: &[u8], total_rows: usize) -> (Builder, Vec<u8>) {
        let marker = u16le("Binary:\n");
        let end = find_even(file, &marker, 0).expect("binary raw") + marker.len();
        let text: String = String::from_utf16_lossy(
            &file[..end]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect::<Vec<_>>(),
        );
        let field = |k: &str| {
            text.lines()
                .find_map(|l| l.strip_prefix(k))
                .map(|v| v.trim().to_string())
                .unwrap_or_default()
        };
        let nvars: u32 = field("No. Variables:").parse().expect("No. Variables");
        let flags = field("Flags:");
        let form = if flags.contains("complex") {
            2
        } else if flags.contains("double") {
            1
        } else {
            0
        };
        // `No. Points: <count>` -> `No. Points: stream`
        let key = u16le("No. Points:");
        let p = find_even(&file[..end], &key, 0).expect("No. Points");
        let nl = find_even(&file[..end], &u16le("\n"), p).expect("line end");
        let mut header = file[..p].to_vec();
        header.extend_from_slice(&u16le("No. Points: stream"));
        header.extend_from_slice(&file[nl..end]);
        let body = file[end..].to_vec();
        let rec = body.len().checked_div(total_rows).unwrap_or(0);
        assert_eq!(rec * total_rows, body.len(), "records");
        let b = Builder {
            out: preamble(1, 0),
            frames: 0,
            rows: 0,
            steps: 0,
            rec,
            nvars,
            form,
            header,
        };
        (b, body)
    }

    pub fn push(&mut self, tag: &[u8; 4], flags: u32, payload: &[u8]) {
        self.out.extend_from_slice(&frame(tag, flags, payload));
        self.frames += 1;
    }

    pub fn head(&mut self) {
        let mut p = Vec::new();
        p.extend_from_slice(&self.nvars.to_le_bytes());
        p.extend_from_slice(&(self.rec as u32).to_le_bytes());
        p.extend_from_slice(&[self.form, 0, 0, 0]);
        p.extend_from_slice(&(self.header.len() as u32).to_le_bytes());
        p.extend_from_slice(&self.header.clone());
        self.push(b"HEAD", 0, &p);
    }

    pub fn step(&mut self, label: &str) {
        let mut p = Vec::new();
        p.extend_from_slice(&self.steps.to_le_bytes());
        p.extend_from_slice(&self.rows.to_le_bytes());
        p.extend_from_slice(&(label.len() as u32).to_le_bytes());
        p.extend_from_slice(label.as_bytes());
        self.push(b"STEP", 0, &p);
        self.steps += 1;
    }

    /// One ROWS frame of whole records.
    pub fn rows(&mut self, recs: &[u8]) {
        let n = recs.len() / self.rec;
        assert!(n >= 1 && n * self.rec == recs.len());
        let mut p = Vec::new();
        p.extend_from_slice(&self.rows.to_le_bytes());
        p.extend_from_slice(&(n as u32).to_le_bytes());
        p.extend_from_slice(&0u32.to_le_bytes());
        p.extend_from_slice(recs);
        self.push(b"ROWS", 0, &p);
        self.rows += n as u64;
    }

    /// The END payload for the counts so far (`stepped`: the point count, else 0).
    pub fn end_payload(&self, stepped: bool) -> Vec<u8> {
        let mut p = Vec::new();
        p.extend_from_slice(&self.rows.to_le_bytes());
        p.extend_from_slice(&(if stepped { self.steps } else { 0 }).to_le_bytes());
        p.extend_from_slice(&(self.rows * self.rec as u64).to_le_bytes());
        p.extend_from_slice(&self.frames.to_le_bytes());
        p
    }

    pub fn end(&mut self, stepped: bool) {
        let p = self.end_payload(stepped);
        self.push(b"END\0", 0, &p);
    }

    pub fn erro(&mut self, code: i32, msg: &str) {
        let mut p = Vec::new();
        p.extend_from_slice(&code.to_le_bytes());
        p.extend_from_slice(&0u32.to_le_bytes());
        p.extend_from_slice(&self.rows.to_le_bytes());
        p.extend_from_slice(&(msg.len() as u32).to_le_bytes());
        p.extend_from_slice(msg.as_bytes());
        self.push(b"ERRO", 0, &p);
    }
}

/// A complete stream of the file raw `file` whose points have `runs[i]` rows (one entry =
/// unstepped: no STEP frames), `labels[i]` per point, records in ROWS blocks of at most
/// `block` rows (blocks never span two points).
pub fn encode(file: &[u8], runs: &[usize], labels: &[&str], block: usize) -> Vec<u8> {
    let total: usize = runs.iter().sum();
    let (mut b, body) = Builder::from_file_raw(file, total);
    let stepped = runs.len() > 1;
    b.head();
    let mut at = 0usize;
    for (i, &n) in runs.iter().enumerate() {
        if stepped {
            b.step(labels.get(i).copied().unwrap_or(""));
        }
        let mut k = 0;
        while k < n {
            let m = block.min(n - k);
            let r0 = (at + k) * b.rec;
            b.rows(&body[r0..r0 + m * b.rec]);
            k += m;
        }
        at += n;
    }
    b.end(stepped);
    b.out
}
