use std::io::{self, Read};
const PHASES: [&str; 10] = [
    "baseline",
    "time",
    "weather",
    "control",
    "traffic",
    "recovery",
    "pedestrians",
    "unload",
    "failure_pending",
    "failure_restored",
];
fn check(input: &str) -> Result<(), String> {
    let mut rows = input.lines();
    let mut previous = None;
    let mut settings = [[0u32; 4]; 10];
    let mut counts = [[[0u32; 3]; 2]; 10];
    for (i, phase) in PHASES.iter().enumerate() {
        for j in 0..3 {
            let mut fields = rows
                .next()
                .ok_or_else(|| format!("missing {phase}"))?
                .split_whitespace();
            let elapsed = fields
                .next()
                .and_then(|x| x.parse::<u32>().ok())
                .ok_or("invalid timestamp")?;
            if let Some(last) = previous {
                let gap = elapsed.checked_sub(last).ok_or("time reversed")?;
                if !(900..=1100).contains(&gap) && !(j == 0 && (900..=30000).contains(&gap)) {
                    return Err(format!("bad cadence at {phase}"));
                }
            }
            previous = Some(elapsed);
            if fields.next() != Some(*phase) {
                return Err(format!("expected {phase}"));
            }
            let values = fields
                .map(str::parse::<u32>)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| "invalid readback")?;
            if values.len() != 6 || values[0] >= 1440 || values[2] > 100 || values[3] > 100 {
                return Err(format!("invalid settings at {phase}"));
            }
            if j == 0 {
                settings[i].copy_from_slice(&values[..4]);
            } else if settings[i] != values[..4] {
                return Err(format!("unstable {phase}"));
            }
            counts[i][0][j] = values[4];
            counts[i][1][j] = values[5];
        }
    }
    if rows.next().is_some() {
        return Err("extra observations".into());
    }
    let base = settings[0];
    let [minute, weather, cars, peds] = settings[3];
    let low_cars = settings[4][2];
    let low_peds = settings[6][3];
    if minute == base[0]
        || weather == base[1]
        || low_cars >= cars
        || low_peds >= peds
        || settings
            != [
                base,
                [minute, base[1], base[2], base[3]],
                [minute, weather, base[2], base[3]],
                settings[2],
                [minute, weather, low_cars, peds],
                settings[3],
                [minute, weather, cars, low_peds],
                base,
                [minute, weather, low_cars, low_peds],
                base,
            ]
    {
        return Err("unexpected change or incomplete restoration".into());
    }
    for (axis, trial, other) in [(0, 4, 6), (1, 6, 4)] {
        let mut control = counts[3][axis].to_vec();
        control.extend(counts[5][axis]);
        control.sort_unstable();
        let range = control[0]..=control[5];
        let reduced = counts[trial][axis];
        if reduced.iter().any(|&n| n >= control[0])
            || counts[other][axis].iter().any(|n| !range.contains(n))
        {
            return Err(format!(
                "{} inconclusive: controls {control:?}, reduced {reduced:?}, other {:?}",
                PHASES[trial], counts[other][axis]
            ));
        }
        println!(
            "{} controls {control:?}, reduced {reduced:?}, other {:?}",
            PHASES[trial], counts[other][axis]
        );
    }
    Ok(())
}
fn main() -> Result<(), String> {
    let mut input = String::new();
    io::stdin()
        .read_to_string(&mut input)
        .map_err(|e| e.to_string())?;
    check(&input)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn trace() -> String {
        let mut rows = String::new();
        for (i, (phase, settings)) in [
            ("baseline", "480 1 100 100"),
            ("time", "1200 1 100 100"),
            ("weather", "1200 2 100 100"),
            ("control", "1200 2 100 100"),
            ("traffic", "1200 2 0 100"),
            ("recovery", "1200 2 100 100"),
            ("pedestrians", "1200 2 100 0"),
            ("unload", "480 1 100 100"),
            ("failure_pending", "1200 2 0 0"),
            ("failure_restored", "480 1 100 100"),
        ]
        .iter()
        .enumerate()
        {
            for j in 0..3 {
                let cars = if i == 4 { 1 } else { 10 + j };
                let peds = if i == 6 { 2 } else { 8 + j };
                rows.push_str(&format!(
                    "{} {phase} {settings} {cars} {peds}\n",
                    (3 * i + j + 1) * 1000
                ));
            }
        }
        rows
    }
    #[test]
    fn separate_effects() {
        check(&trace()).unwrap();
    }
    #[test]
    fn rejects_noise_and_cross_effects() {
        for pair in [
            ("1 8\n", "10 8\n"),
            ("10 2\n", "1 2\n"),
            ("traffic 1200 2 0 100", "traffic 1200 2 0 0"),
        ] {
            assert!(check(&trace().replace(pair.0, pair.1)).is_err());
        }
    }
    #[test]
    fn requires_both_restorations() {
        for phase in ["unload", "failure_restored"] {
            assert!(
                check(&trace().replace(&format!("{phase} 480"), &format!("{phase} 481"))).is_err()
            );
        }
    }
    #[test]
    fn rejects_missing_or_replayed_samples() {
        assert!(check(&trace().replace("2000 baseline", "1000 baseline")).is_err());
        assert!(check(&trace().lines().take(29).collect::<Vec<_>>().join("\n")).is_err());
    }
}
