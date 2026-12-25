//! How fast we climbed.

/// Metres of height gained in an hour.
pub fn pace(metres: f32, hours: f32) -> f32 {
    metres / hours
}

fn main() {
    let legs = [("Refuge", 912., 2.58), ("Summit", 455., 1.58)];
    for (name, metres, hours) in legs {
        println!("{name}: {:.0} m/h", pace(metres, hours));
    }
}
