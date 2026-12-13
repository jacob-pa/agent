use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub fn elapsed(seconds: u64) -> String {
    let units = [
        (seconds / 86_400, "d"),
        (seconds / 3_600 % 24, "h"),
        (seconds / 60 % 60, "min"),
        (seconds % 60, "s"),
    ];
    let (larger, smallest) = units.split_at(3);
    let parts: Vec<String> = larger
        .iter()
        .skip_while(|(count, _)| *count == 0)
        .chain(smallest)
        .map(|(count, unit)| format!("{count} {unit}"))
        .collect();
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_time_shows_only_seconds() {
        assert_eq!(elapsed(0), "0 s");
        assert_eq!(elapsed(59), "59 s");
    }

    #[test]
    fn time_keeps_zero_units_after_the_largest() {
        assert_eq!(elapsed(3_600), "1 h 0 min 0 s");
    }

    #[test]
    fn time_counts_days() {
        assert_eq!(elapsed(90_061), "1 d 1 h 1 min 1 s");
    }
}
