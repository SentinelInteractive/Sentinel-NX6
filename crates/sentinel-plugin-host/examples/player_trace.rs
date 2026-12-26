// The trial uses two requested positions and a one-second collision timeout.
fn position(fields: &[&str]) -> Result<[f64; 3], String> {
    let mut p = [0.0; 3];
    for (v, field) in p.iter_mut().zip(fields) {
        *v = field
            .parse::<f64>()
            .ok()
            .filter(|x| x.is_finite())
            .ok_or("invalid coordinate")?;
    }
    Ok(p)
}
fn near(a: [f64; 3], b: [f64; 3]) -> bool {
    a.into_iter()
        .zip(b)
        .map(|(x, y)| (x - y).powi(2))
        .sum::<f64>()
        <= 0.25
}
fn check(input: &str) -> Result<(), String> {
    let mut lines = input.lines();
    let targets: Vec<_> = lines
        .next()
        .ok_or("missing destinations")?
        .split_whitespace()
        .collect();
    if targets.len() != 6 {
        return Err("expected two destinations".into());
    }
    let dest = position(&targets[..3])?;
    let retry = position(&targets[3..])?;
    let mut origin = [0.; 3];
    let mut initial = (0, 0, "");
    let mut changed = 0;
    let mut last = None;
    let mut started = 0;
    for phase in [
        "baseline",
        "request",
        "ready",
        "arrived",
        "retry",
        "timeout",
        "rollback",
        "appearance",
        "model",
        "unload",
    ] {
        let row: Vec<_> = lines
            .next()
            .ok_or_else(|| format!("missing {phase}"))?
            .split_whitespace()
            .collect();
        if row.len() != 10 || row[0] != phase {
            return Err(format!("expected {phase}"));
        }
        let time = row[1].parse::<u32>().map_err(|_| "invalid time")?;
        if time > 300000 || last.is_some_and(|prev| time <= prev) {
            return Err("invalid timeline".into());
        }
        last = Some(time);
        let pos = position(&row[2..5])?;
        let id = |i: usize| {
            row[i]
                .parse::<u64>()
                .ok()
                .filter(|x| *x > 0)
                .ok_or("invalid identity")
        };
        let state = (id(5)?, id(6)?, row[7]);
        if phase == "baseline" {
            origin = pos;
            initial = state;
            if near(origin, dest) || near(origin, retry) || near(dest, retry) {
                return Err("destinations overlap".into());
            }
        }
        let expected = match phase {
            "baseline" | "request" | "ready" | "unload" => origin,
            _ => dest,
        };
        if !near(pos, expected) {
            return Err(format!("wrong position at {phase}"));
        }
        let ready = match phase {
            "baseline" | "request" => ["0", "0"],
            "retry" => {
                started = time;
                ["0", "0"]
            }
            "timeout" if time - started >= 1000 => ["1", "0"],
            "timeout" => return Err("premature timeout".into()),
            _ => ["1", "1"],
        };
        if row[8..] != ready {
            return Err(format!("wrong streaming or collision state at {phase}"));
        }
        let valid = match phase {
            "appearance" => state.0 == initial.0 && state.1 == initial.1 && state.2 != initial.2,
            "model" => {
                changed = state.0;
                changed != initial.0 && state.1 != initial.1
            }
            "unload" => {
                state.0 != changed
                    && state.0 != initial.0
                    && state.1 == initial.1
                    && state.2 == initial.2
            }
            _ => state == initial,
        };
        if !valid {
            return Err(format!("wrong player state at {phase}"));
        }
    }
    if lines.next().is_some() {
        return Err("unexpected extra readback".into());
    }
    Ok(())
}
fn main() {
    if let Err(reason) = check(&std::io::read_to_string(std::io::stdin()).unwrap()) {
        eprintln!("{reason}");
        std::process::exit(1);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    const TRACE: &str = "101 2 3 201 2 3\nbaseline 0 1 2 3 10 7 1 0 0
request 10 1 2 3 10 7 1 0 0
ready 20 1 2 3 10 7 1 1 1
arrived 30 101 2 3 10 7 1 1 1
retry 40 101 2 3 10 7 1 0 0
timeout 1040 101 2 3 10 7 1 1 0
rollback 1050 101 2 3 10 7 1 1 1
appearance 1060 101 2 3 10 7 2 1 1
model 1070 101 2 3 11 8 3 1 1
unload 1080 1 2 3 12 7 1 1 1";
    #[test]
    fn complete_trial() {
        check(TRACE).unwrap();
    }
    #[test]
    fn rejects_inconsistent_readbacks() {
        for (old, new) in [
            ("ready 20 1 2 3 10 7 1 1 1", "ready 20 1 2 3 10 7 1 1 0"),
            ("arrived 30 101", "arrived 30 1"),
            ("timeout 1040", "timeout 50"),
            ("rollback 1050 101", "rollback 1050 1"),
            ("7 2 1 1", "7 1 1 1"),
            ("11 8", "10 8"),
            ("11 8", "11 7"),
            ("12 7 1", "12 7 2"),
            ("12 7 1", "11 7 1"),
            ("unload 1080 1", "unload 1080 NaN"),
        ] {
            assert!(TRACE.contains(old));
            assert!(check(&TRACE.replace(old, new)).is_err(), "accepted {new}");
        }
        assert!(check(TRACE.split("unload").next().unwrap()).is_err());
        assert!(check(&format!("{TRACE}\n{TRACE}")).is_err());
    }
}
