//! The band scope's bars for the Waterfall page: `SCOPE` (0x7E), a message only RustPlug's test firmware has
//! (Ferrite 0.9.10 plus one patch; upstream Ferrite answers `UnknownType`). The layout mirrors that firmware's
//! `ferrite_core::link::scope`: version, flags, centre (u32, 10 Hz), step (u16, 10 Hz), bar count, sweep count,
//! the first bar in this answer, how many follow, then the bars (0 not swept, else dBm + 160).

/// The request type. High in the range, so a number upstream Ferrite adds later doesn't collide.
pub const SCOPE: u8 = 0x7E;
/// The answer layout this client reads.
pub const VERSION: u8 = 1;
const RUNNING: u8 = 1;
const LISTENING: u8 = 2;
const OPEN: u8 = 4;
/// The bytes before the bars.
pub const HEAD: usize = 12;

/// One sweep of the band scope as the radio last measured it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScopeFrame {
    /// The scope screen is on (sweeping or listening). When false the rest is empty.
    pub running: bool,
    /// It holds on one frequency to listen; the bars stand still meanwhile.
    pub listening: bool,
    /// The squelch is open on the frequency it listens to.
    pub open: bool,
    pub centre_hz: u64,
    pub step_hz: u32,
    /// Counts whole sweeps (wraps at 256): a new value means the bars hold a new sweep.
    pub sweeps: u8,
    /// One level per bar: 0 not swept, else dBm + 160.
    pub bars: Vec<u8>,
}

impl ScopeFrame {
    /// Bar `i`'s frequency, as the radio's scope screen labels it (the centre is bar n / 2).
    pub fn bar_hz(&self, i: usize) -> u64 {
        let n = self.bars.len() as i64;
        let f = self.centre_hz as i64 + (i as i64 - n / 2) * self.step_hz as i64;
        f.max(0) as u64
    }

    /// A bar's level in dBm, or `None` when it wasn't swept.
    pub fn dbm(level: u8) -> Option<i16> {
        (level != 0).then(|| level as i16 - 160)
    }
}

/// One answer: the frame's head with this answer's bars, the sweep's bar count, and the first bar here.
#[derive(Debug, PartialEq, Eq)]
pub struct Part {
    pub frame: ScopeFrame,
    pub n: usize,
    pub from: usize,
}

/// Parse one `SCOPE` answer (after the status byte). `None` for an unknown version or a short answer.
pub fn parse(rest: &[u8]) -> Option<Part> {
    let (&version, &flags) = (rest.first()?, rest.get(1)?);
    if version != VERSION {
        return None;
    }
    if flags & RUNNING == 0 {
        return Some(Part { frame: ScopeFrame::default(), n: 0, from: 0 });
    }
    let h = rest.get(..HEAD)?;
    let centre = u32::from_le_bytes([h[2], h[3], h[4], h[5]]);
    let step = u16::from_le_bytes([h[6], h[7]]);
    let (n, sweeps, from, count) = (h[8] as usize, h[9], h[10] as usize, h[11] as usize);
    let bars = rest.get(HEAD..HEAD + count)?.to_vec();
    if from + count > n {
        return None;
    }
    Some(Part {
        frame: ScopeFrame {
            running: true,
            listening: flags & LISTENING != 0,
            open: flags & OPEN != 0,
            centre_hz: centre as u64 * 10,
            step_hz: step as u32 * 10,
            sweeps,
            bars,
        },
        n,
        from,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(flags: u8, n: u8, from: u8, bars: &[u8]) -> Vec<u8> {
        let mut a = vec![VERSION, flags];
        a.extend_from_slice(&14_600_000u32.to_le_bytes()); // 146 MHz in 10 Hz
        a.extend_from_slice(&1_250u16.to_le_bytes()); // 12.5 kHz
        a.extend_from_slice(&[n, 9, from, bars.len() as u8]);
        a.extend_from_slice(bars);
        a
    }

    #[test]
    fn scope_off_is_an_empty_frame() {
        let p = parse(&[VERSION, 0]).unwrap();
        assert!(!p.frame.running);
        assert!(p.frame.bars.is_empty());
    }

    #[test]
    fn a_sweep_parses_with_frequencies_and_levels() {
        let p = parse(&answer(RUNNING | LISTENING | OPEN, 4, 0, &[0, 40, 80, 120])).unwrap();
        let f = &p.frame;
        assert!(f.running && f.listening && f.open);
        assert_eq!((f.centre_hz, f.step_hz, f.sweeps, p.n, p.from), (146_000_000, 12_500, 9, 4, 0));
        assert_eq!(f.bar_hz(2), 146_000_000, "the centre is bar n / 2");
        assert_eq!(f.bar_hz(0), 145_975_000);
        assert_eq!(f.bars.iter().map(|&b| ScopeFrame::dbm(b)).collect::<Vec<_>>(), [None, Some(-120), Some(-80), Some(-40)]);
    }

    #[test]
    fn bad_answers_are_refused() {
        assert_eq!(parse(&[2, 0]), None, "an unknown version");
        assert_eq!(parse(&answer(RUNNING, 4, 0, &[1, 2, 3, 4])[..HEAD + 2]), None, "short");
        assert_eq!(parse(&answer(RUNNING, 4, 3, &[1, 2])), None, "past the sweep's end");
    }
}
