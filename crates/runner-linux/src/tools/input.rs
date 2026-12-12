use runner::tools::input::WholeNumber;

pub type Count = WholeNumber<1, { usize::MAX as u64 }>;

pub fn count_or(count: Option<Count>, default: usize) -> usize {
    count.map_or(default, |count| count.get() as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_count_gives_the_default() {
        assert_eq!(count_or(None, 7), 7);
    }

    #[test]
    fn a_given_count_is_taken() {
        let count = Count::try_from(3).unwrap();
        assert_eq!(count_or(Some(count), 7), 3);
    }
}
