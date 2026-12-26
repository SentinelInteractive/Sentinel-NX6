//! Readback order: source frame ticket phase mutation_failed owned occupants
//! speed xyz engine_health primary secondary livery engine lights left right siren.
use std::io::{self, Read};

fn verify(input: &str) -> bool {
    let phases = [
        "baseline", "changed", "restored", "baseline", "partial", "failed", "restored",
    ];
    let mut frame = 0u64;
    let mut ticket = 0u64;
    let mut states = [[0i32; 8]; 7];
    let mut lines = input.lines();
    for (i, phase) in phases.iter().enumerate() {
        let Some(line) = lines.next() else {
            return false;
        };
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.len() != 20
            || fields[0] != "live"
            || fields[3] != *phase
            || fields[4] != if i == 5 { "true" } else { "false" }
            || fields[5..7] != ["1", "0"]
        {
            return false;
        }
        let Ok(next) = fields[1].parse::<u64>() else {
            return false;
        };
        let Ok(id) = fields[2].parse::<u64>() else {
            return false;
        };
        if next <= frame || id == 0 || (id != ticket) != matches!(i, 0 | 3) {
            return false;
        }
        frame = next;
        ticket = id;
        for (field, range) in fields[7..12].iter().zip([
            0.0..=1e5,
            -1e8..=1e8,
            -1e8..=1e8,
            -1e8..=1e8,
            -4000.0..=1000.0,
        ]) {
            if !field.parse::<f64>().is_ok_and(|v| range.contains(&v)) {
                return false;
            }
        }
        for (j, field) in fields[12..].iter().enumerate() {
            let Ok(value) = field.parse::<i32>() else {
                return false;
            };
            let range = match j {
                0 | 1 => 0..=255,
                2 => -1..=255,
                _ => 0..=1,
            };
            if !range.contains(&value) {
                return false;
            }
            states[i][j] = value;
        }
    }
    let [base, changed, restored, retry, partial, failed, rollback] = states;
    lines.next().is_none()
        && base == restored
        && retry == rollback
        && partial == failed
        && base.iter().zip(changed).all(|(&a, b)| a != b)
        && changed[2] >= 0
        && retry[0] != partial[0]
        && retry[1] != partial[1]
        && retry[2..] == partial[2..]
}
fn main() {
    let mut data = String::new();
    if io::stdin().read_to_string(&mut data).is_err() || !verify(&data) {
        eprintln!(
            "Invalid vehicle readback, telemetry, ownership, failure or restoration sequence"
        );
        std::process::exit(1);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn trace() -> String {
        [
            "baseline", "changed", "restored", "baseline", "partial", "failed", "restored",
        ]
        .iter()
        .enumerate()
        .map(|(i, phase)| {
            let state = match i {
                1 => "3 4 1 1 1 1 1 1",
                4 | 5 => "3 4 0 0 0 0 0 0",
                _ => "1 2 0 0 0 0 0 0",
            };
            format!(
                "live {} {} {phase} {} 1 0 0 10 20 30 990 {state}\n",
                i + 1,
                if i < 3 { 8 } else { 9 },
                i == 5
            )
        })
        .collect()
    }
    #[test]
    fn accepts_both_restorations() {
        assert!(verify(&trace()));
    }
    #[test]
    fn rejects_wrong_source_identity_order_or_missing_failure() {
        for (from, to) in [
            ("live", "mock"),
            ("2 8 changed", "2 9 changed"),
            ("4 9 baseline", "3 9 baseline"),
            ("failed true", "failed false"),
            ("partial", "ack"),
            (" 9 ", " 8 "),
        ] {
            assert!(!verify(&trace().replace(from, to)), "{from}");
        }
        assert!(!verify(
            &trace().lines().take(6).collect::<Vec<_>>().join("\n")
        ));
        assert!(!verify(&trace().repeat(2)));
    }
    #[test]
    fn rejects_each_unchanged_property_and_incomplete_rollback() {
        for i in 0..8 {
            let mut changed = [3, 4, 1, 1, 1, 1, 1, 1];
            changed[i] = [1, 2, 0, 0, 0, 0, 0, 0][i];
            assert!(!verify(&trace().replace(
                "3 4 1 1 1 1 1 1",
                &changed.map(|n| n.to_string()).join(" ")
            )));
        }
        assert!(!verify(&format!(
            "{}1",
            trace().trim_end().trim_end_matches('0')
        )));
        assert!(!verify(&trace().replace("3 4 0 0", "1 2 0 0")));
    }
    #[test]
    fn rejects_occupied_unowned_or_invalid_telemetry() {
        for bad in [
            "0 0 0 10 20 30 990",
            "1 1 0 10 20 30 990",
            "1 0 -1 10 20 30 990",
            "1 0 0 NaN 20 30 990",
            "1 0 0 10 20 30 inf",
        ] {
            assert!(!verify(&trace().replace("1 0 0 10 20 30 990", bad)));
        }
    }
}
