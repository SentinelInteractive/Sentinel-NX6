//! One sample per line from the owned-ped observer, after removing the run prefix:
//! source frame milliseconds player actor companion owned_count activity target
//! actor_xyz goal_xyz relationship behaviour. Target is a ped ID or clip/scenario ID.
//! Interrupted and cancelled retain the stopped activity ID. Deleted means both gone.
use std::io::{self, Read};

const ORDER: [&str; 19] = [
    "baseline",
    "changed",
    "walk",
    "walk",
    "run",
    "run",
    "follow_player",
    "follow_player",
    "follow_ped",
    "follow_ped",
    "animation",
    "animation",
    "interrupted",
    "scenario",
    "scenario",
    "cancelled",
    "idle",
    "restored",
    "deleted",
];
struct Sample {
    frame: u64,
    ms: u64,
    ids: [u64; 3],
    target: u64,
    pos: [f64; 3],
    goal: [f64; 3],
    state: [u64; 2],
}
fn parse(line: &str, step: usize) -> Option<Sample> {
    let f: Vec<_> = line.split_whitespace().collect();
    if f.len() != 17
        || f[0] != "live"
        || f[7] != ORDER[step]
        || f[6] != if step == 18 { "0" } else { "2" }
    {
        return None;
    }
    let id = |i: usize| f[i].parse::<u64>().ok();
    let xyz = |i: usize| {
        f[i].parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && v.abs() < 1e8)
    };
    let ids = [id(3)?, id(4)?, id(5)?];
    if ids.contains(&0) || ids[0] == ids[1] || ids[1] == ids[2] || ids[0] == ids[2] {
        return None;
    }
    Some(Sample {
        frame: id(1)?,
        ms: id(2)?,
        ids,
        target: id(8)?,
        pos: [xyz(9)?, xyz(10)?, xyz(11)?],
        goal: [xyz(12)?, xyz(13)?, xyz(14)?],
        state: [id(15)?, id(16)?],
    })
}
fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    a.into_iter()
        .zip(b)
        .map(|(x, y)| (x - y).powi(2))
        .sum::<f64>()
        .sqrt()
}
fn verify(lines: &[String]) -> Result<(), String> {
    if lines.len() != ORDER.len() {
        return Err("incomplete or duplicate task sequence".into());
    }
    let s: Vec<_> = lines
        .iter()
        .enumerate()
        .map(|(i, line)| {
            parse(line, i).ok_or_else(|| format!("invalid {} sample {}", ORDER[i], i + 1))
        })
        .collect::<Result<_, _>>()?;
    let initial = &s[0];
    let changed = s[1].state;
    if initial.frame == 0 || initial.state[0] == changed[0] || initial.state[1] == changed[1] {
        return Err("missing baseline or state change".into());
    }
    for (i, row) in s.iter().enumerate() {
        let target = match i {
            6 | 7 => initial.ids[0],
            8 | 9 => initial.ids[2],
            10..=12 => s[10].target,
            13..=15 => s[13].target,
            _ => 0,
        };
        if row.ids != initial.ids
            || row.target != target
            || ((10..=15).contains(&i) && target == 0)
            || row.state
                != if (1..=16).contains(&i) {
                    changed
                } else {
                    initial.state
                }
        {
            return Err(format!(
                "inconsistent identity, target or state at {}",
                ORDER[i]
            ));
        }
        if i > 0 && (row.frame <= s[i - 1].frame || row.ms <= s[i - 1].ms) {
            return Err("unordered observation".into());
        }
    }
    let mut walk_speed = 0.;
    for i in [2, 4, 6, 8] {
        let (a, b) = (&s[i], &s[i + 1]);
        let travel = distance(a.pos, b.pos);
        let remaining = distance(b.pos, b.goal);
        let speed = travel * 1000. / (b.ms - a.ms) as f64;
        if travel < 0.25
            || distance(a.pos, a.goal) <= remaining
            || distance(b.pos, a.goal) >= distance(a.pos, a.goal)
            || (i < 6 && (a.goal != b.goal || remaining > 1.))
            || (i == 4 && speed <= walk_speed)
        {
            return Err(format!("no confirmed {} progress", ORDER[i]));
        }
        if i == 2 {
            walk_speed = speed;
        }
    }
    Ok(())
}
fn main() -> Result<(), String> {
    let mut text = String::new();
    io::stdin()
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    verify(&text.lines().map(String::from).collect::<Vec<_>>())
}
#[cfg(test)]
mod tests {
    use super::*;
    fn capture() -> Vec<String> {
        let mut rows = Vec::new();
        for (i, (action, target, x, goal, rel, behaviour)) in [
            ("baseline", 0, 0, 0, 1, 2),
            ("changed", 0, 0, 0, 3, 4),
            ("walk", 0, 0, 3, 3, 4),
            ("walk", 0, 3, 3, 3, 4),
            ("run", 0, 3, 10, 3, 4),
            ("run", 0, 10, 10, 3, 4),
            ("follow_player", 11, 10, 15, 3, 4),
            ("follow_player", 11, 14, 16, 3, 4),
            ("follow_ped", 33, 14, 20, 3, 4),
            ("follow_ped", 33, 19, 21, 3, 4),
            ("animation", 55, 19, 0, 3, 4),
            ("animation", 55, 19, 0, 3, 4),
            ("interrupted", 55, 19, 0, 3, 4),
            ("scenario", 66, 19, 0, 3, 4),
            ("scenario", 66, 19, 0, 3, 4),
            ("cancelled", 66, 19, 0, 3, 4),
            ("idle", 0, 19, 0, 3, 4),
            ("restored", 0, 19, 0, 1, 2),
            ("deleted", 0, 19, 0, 1, 2),
        ]
        .into_iter()
        .enumerate()
        {
            let owned = if action == "deleted" { 0 } else { 2 };
            rows.push(format!("live {} {} 11 22 33 {owned} {action} {target} {x} 0 0 {goal} 0 0 {rel} {behaviour}",i+1,1000*(i+1)));
        }
        rows
    }
    #[test]
    fn complete_sequence() {
        verify(&capture()).unwrap();
    }
    #[test]
    fn missing_or_duplicate_sample() {
        for i in 0..capture().len() {
            let mut rows = capture();
            rows.remove(i);
            assert!(verify(&rows).is_err());
            let mut rows = capture();
            rows.insert(i, rows[i].clone());
            assert!(verify(&rows).is_err());
        }
    }
    #[test]
    fn reject_contradictions() {
        for (i, col, bad) in [
            (0, 0, "mock"),
            (1, 15, "1"),
            (2, 1, "2"),
            (3, 9, "0"),
            (5, 12, "20"),
            (5, 2, "9000"),
            (7, 8, "33"),
            (9, 5, "22"),
            (10, 8, "0"),
            (11, 8, "56"),
            (12, 7, "ack"),
            (14, 9, "NaN"),
            (15, 7, "scenario"),
            (16, 7, "running"),
            (17, 16, "4"),
            (18, 6, "1"),
        ] {
            let mut rows = capture();
            let mut fields: Vec<_> = rows[i].split_whitespace().collect();
            fields[col] = bad;
            rows[i] = fields.join(" ");
            assert!(verify(&rows).is_err(), "{i}/{col}");
        }
    }
}
