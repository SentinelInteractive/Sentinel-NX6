use std::io::{self, Read};

// Both readback masks use bit 0 for the driver and bit 1 for the passenger.
const STEPS: [(&str, &str, &str); 10] = [
    ("empty", "0", "idle"),
    ("driver", "1", "idle"),
    ("seated", "3", "idle"),
    ("moving", "3", "autonomous"),
    ("interrupted", "3", "cancelled"),
    ("stopped", "3", "idle"),
    ("resumed", "3", "autonomous"),
    ("arrived", "3", "completed"),
    ("passenger_out", "1", "idle"),
    ("exited", "0", "idle"),
];
const ARRIVAL_METRES: f64 = 5.0;
fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1]).hypot(a[2] - b[2])
}
fn valid(trace: &str) -> bool {
    let mut lines = trace.lines();
    let mut frame = 0;
    let mut target = None;
    let mut last = [0.; 3];
    for (phase, mask, state) in STEPS {
        let Some(line) = lines.next() else {
            return false;
        };
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.len() != 12 || fields[1..5] != [phase, mask, mask, state] {
            return false;
        }
        let Ok(next) = fields[0].parse::<u64>() else {
            return false;
        };
        if next <= frame {
            return false;
        }
        frame = next;
        let mut values = [0.; 7];
        for (slot, text) in values.iter_mut().zip(&fields[5..]) {
            let Ok(n) = text.parse::<f64>() else {
                return false;
            };
            if !n.is_finite() {
                return false;
            }
            *slot = n;
        }
        let [speed, x, y, z, tx, ty, tz] = values;
        let pos = [x, y, z];
        let goal = [tx, ty, tz];
        let remaining = distance(pos, goal);
        if *target.get_or_insert(goal) != goal || !remaining.is_finite() || speed < 0. {
            return false;
        }
        let ok = match phase {
            "moving" | "resumed" => {
                speed > 0.5 && remaining > ARRIVAL_METRES && remaining + 1.0 < distance(last, goal)
            }
            "interrupted" => remaining > ARRIVAL_METRES,
            "arrived" => speed <= 0.5 && remaining <= ARRIVAL_METRES,
            "passenger_out" | "exited" => {
                speed <= 0.5 && remaining <= ARRIVAL_METRES && distance(pos, last) <= 1.
            }
            "empty" => speed <= 0.5 && remaining > ARRIVAL_METRES,
            _ => speed <= 0.5 && remaining > ARRIVAL_METRES && distance(pos, last) <= 1.,
        };
        if !ok {
            return false;
        }
        last = pos;
    }
    lines.next().is_none()
}
fn main() -> io::Result<()> {
    let mut trace = String::new();
    io::stdin().read_to_string(&mut trace)?;
    if !valid(&trace) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "inconsistent seat, task or route readbacks",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const TRACE: &str = "1 empty 0 0 idle 0 0 0 0 30 0 0
2 driver 1 1 idle 0 0 0 0 30 0 0
3 seated 3 3 idle 0 0 0 0 30 0 0
4 moving 3 3 autonomous 5 6 0 0 30 0 0
5 interrupted 3 3 cancelled 0 8 0 0 30 0 0
6 stopped 3 3 idle 0 8 0 0 30 0 0
7 resumed 3 3 autonomous 5 16 0 0 30 0 0
8 arrived 3 3 completed 0 27 4 0 30 0 0
9 passenger_out 1 1 idle 0 27 4 0 30 0 0
10 exited 0 0 idle 0 27 4 0 30 0 0";
    #[test]
    fn arrival_at_five_metres_is_inclusive() {
        assert!(valid(TRACE));
    }
    #[test]
    fn rejects_conflicting_seat_and_ped_reads() {
        for change in ["seated 3 1", "seated 2 2", "seated 0 0"] {
            assert!(!valid(&TRACE.replace("seated 3 3", change)));
        }
        assert!(!valid(&TRACE.replace("exited 0 0", "exited 0 1")));
    }
    #[test]
    fn interruption_requires_a_stop_and_new_progress() {
        for (old, new) in [
            ("cancelled", "autonomous"),
            ("idle 0 8", "idle 0 11"),
            ("5 16", "5 8"),
            ("7 resumed", "6 resumed"),
            ("5 6", "0 6"),
        ] {
            assert!(!valid(&TRACE.replace(old, new)), "{new}");
        }
    }
    #[test]
    fn rejects_bad_geometry_and_partial_traces() {
        for bad in [
            TRACE.replace("27 4 0", "27 4 1"),
            TRACE.replace("27 4", "NaN 4"),
            TRACE.replacen("30 0 0", "31 0 0", 1),
            TRACE.lines().take(9).collect::<Vec<_>>().join("\n"),
            format!("{TRACE}\n{TRACE}"),
        ] {
            assert!(!valid(&bad));
        }
    }
}
