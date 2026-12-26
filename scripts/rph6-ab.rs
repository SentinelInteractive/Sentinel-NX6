//! Reads one frame trace of a run with `SENTINEL_AB` set: what the switch
//! changed, from neighbouring turns with it off and on.
//!
//! usage: rph6-ab FRAMES.csv START_US END_US [TURN_SECONDS [SETTLE_MS]]
//!
//! The trace has 22 columns (`SENTINEL_FRAME_UTC=1`). The switch is on while
//! `unix microseconds / turn` is odd (`crates/sentinel-gpu/src/ab.rs`). The
//! first SETTLE_MS of a turn are left out: frames prepared before it are still
//! on the card. Each inner turn is held against the mean of the two beside it,
//! which takes a steady drift of the scene out. Turns are few and share
//! neighbours, so the error is a guide, not a proof.
use std::process::ExitCode;

const COLUMNS: usize = 22;
const INTERVAL: usize = 1;
const DRAWS: usize = 2;
const UTC: usize = 21;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Turn {
    index: u64,
    frames: u64,
    us: u64,
    draws: u64,
}

impl Turn {
    fn ms(&self) -> f64 {
        self.us as f64 / 1e3 / self.frames as f64
    }
    fn kdraws(&self) -> f64 {
        self.draws as f64 / 1e3 / self.frames as f64
    }
}

/// The whole turns inside `[start, end]`, their settled frames summed.
fn turns(csv: &str, start: u64, end: u64, turn: u64, settle: u64) -> Result<Vec<Turn>, String> {
    let mut out: Vec<Turn> = Vec::new();
    for (n, line) in csv.lines().enumerate() {
        let row: Vec<u64> = line
            .split(',')
            .map(|f| f.parse().map_err(|_| format!("invalid CSV on line {}", n + 1)))
            .collect::<Result<_, String>>()?;
        if row.len() != COLUMNS {
            return Err(format!("line {}: {} columns, not {COLUMNS}", n + 1, row.len()));
        }
        let (returned, interval) = (row[UTC], row[INTERVAL]);
        let index = returned / turn;
        // The frame's whole interval lies in the settled part of its turn.
        if index * turn < start
            || (index + 1) * turn > end
            || returned.saturating_sub(interval) < index * turn + settle
        {
            continue;
        }
        if out.last().is_none_or(|t| t.index != index) {
            out.push(Turn { index, ..Turn::default() });
        }
        let last = out.last_mut().expect("pushed above");
        last.frames += 1;
        last.us += interval;
        last.draws += row[DRAWS];
    }
    Ok(out)
}

/// Per inner turn, on minus off: milliseconds a frame, thousand draws a frame.
fn differences(turns: &[Turn]) -> Vec<(f64, f64)> {
    turns
        .windows(3)
        .filter(|w| w[0].index + 1 == w[1].index && w[1].index + 1 == w[2].index)
        .map(|w| {
            let sign = if w[1].index % 2 == 1 { 1.0 } else { -1.0 };
            let beside = |f: fn(&Turn) -> f64| (f(&w[0]) + f(&w[2])) / 2.0;
            (
                sign * (w[1].ms() - beside(Turn::ms)),
                sign * (w[1].kdraws() - beside(Turn::kdraws)),
            )
        })
        .collect()
}

fn mean(values: impl Iterator<Item = f64> + Clone) -> f64 {
    values.clone().sum::<f64>() / values.count() as f64
}

/// Mean of on minus off at equal draws, its standard error, and the cost of a
/// thousand draws the differences themselves show.
fn estimate(d: &[(f64, f64)]) -> (f64, f64, f64) {
    let (y, x) = (mean(d.iter().map(|v| v.0)), mean(d.iter().map(|v| v.1)));
    let xx: f64 = d.iter().map(|v| (v.1 - x).powi(2)).sum();
    let xy: f64 = d.iter().map(|v| (v.1 - x) * (v.0 - y)).sum();
    let slope = if xx > 1e-9 { xy / xx } else { 0.0 };
    let left: f64 = d.iter().map(|v| (v.0 - y - slope * (v.1 - x)).powi(2)).sum();
    let n = d.len() as f64;
    let scale = left / (n - 2.0).max(1.0);
    let spread = if xx > 1e-9 { x * x / xx } else { 0.0 };
    (y - slope * x, (scale * (1.0 / n + spread)).sqrt(), slope)
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !(3..=5).contains(&args.len()) {
        return Err("usage: rph6-ab FRAMES.csv START_US END_US [TURN_SECONDS [SETTLE_MS]]".into());
    }
    let number = |i: usize, or: u64| match args.get(i) {
        Some(s) => s.parse::<u64>().map_err(|_| format!("invalid number: {s}")),
        None => Ok(or),
    };
    let turn = number(3, 2)? * 1_000_000;
    let settle = number(4, 400)? * 1_000;
    if turn == 0 || settle >= turn {
        return Err("a turn must be longer than its settling".into());
    }
    let csv = std::fs::read_to_string(&args[0]).map_err(|e| format!("{}: {e}", args[0]))?;
    let turns = turns(&csv, number(1, 0)?, number(2, 0)?, turn, settle)?;
    for (name, odd) in [("off", 0), ("on", 1)] {
        let of = || turns.iter().filter(|t| t.index % 2 == odd);
        let (frames, us): (u64, u64) = of().fold((0, 0), |a, t| (a.0 + t.frames, a.1 + t.us));
        let draws: u64 = of().map(|t| t.draws).sum();
        if frames == 0 {
            return Err(format!("no frames with the switch {name}"));
        }
        println!(
            "{name}: turns={} frames={frames} mean_ms={:.3} draws={}",
            of().count(),
            us as f64 / 1e3 / frames as f64,
            draws / frames
        );
    }
    let d = differences(&turns);
    if d.len() < 6 {
        return Err(format!("only {} inner turns: too few to compare", d.len()));
    }
    let (ms, error, slope) = estimate(&d);
    println!(
        "on minus off: inner_turns={} raw_ms={:+.3} at_equal_draws_ms={ms:+.3} standard_error_ms={error:.3} ms_per_1000_draws={slope:.2}",
        d.len(),
        mean(d.iter().map(|v| v.0)),
    );
    println!(
        "verdict: {}",
        if ms.abs() > 2.5 * error {
            if ms < 0.0 { "faster with the switch on" } else { "slower with the switch on" }
        } else {
            "not told apart from no change"
        }
    );
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TURN: u64 = 4_000_000;

    /// 30 turns of frames that take `base` plus a drift, a cost of draws, and
    /// `gain` where the switch is on.
    fn trace(gain: i64) -> String {
        let (mut at, mut csv) = (100 * TURN, String::new());
        let mut n = 0u64;
        while at < 130 * TURN {
            n += 1;
            let draws = 5000 + (n * 7919) % 1500;
            let on = i64::from(at / TURN % 2 == 1);
            let drift = (at - 100 * TURN) / 40_000;
            let us = (24_000 + drift + draws) as i64 + gain * on;
            at += us as u64;
            csv += &format!("{n},{us},{draws}{},{at}\n", ",0".repeat(18));
        }
        csv
    }

    fn told(gain: i64) -> (f64, f64) {
        let t = turns(&trace(gain), 100 * TURN, 130 * TURN, TURN, 500_000).unwrap();
        assert!(t.len() >= 29);
        let (ms, error, _) = estimate(&differences(&t));
        (ms, error)
    }

    #[test]
    fn a_gain_is_found_through_drift_and_draws() {
        for gain in [-1000, -300, 0, 500] {
            let (ms, error) = told(gain);
            assert!((ms - gain as f64 / 1e3).abs() < 0.05, "{gain}: {ms}");
            assert!(error < 0.05, "{error}");
        }
    }

    #[test]
    fn turns_cut_by_the_window_and_unsettled_frames_are_left_out() {
        let csv = trace(0);
        let t = turns(&csv, 100 * TURN + 1, 130 * TURN, TURN, 500_000).unwrap();
        assert_eq!(t[0].index, 101);
        assert!(t.iter().all(|t| t.us <= TURN - 500_000));
    }

    #[test]
    fn a_broken_trace_is_refused() {
        assert!(turns("1,2,3\n", 0, u64::MAX, TURN, 0).is_err());
        assert!(turns(&"x,".repeat(22), 0, u64::MAX, TURN, 0).is_err());
    }
}
