pub trait Entropy {
    fn random(&self) -> u32;
}

/// A seed for the network stack or TLS, from two draws.
pub fn seed(entropy: &dyn Entropy) -> u64 {
    (u64::from(entropy.random()) << 32) | u64::from(entropy.random())
}

#[cfg(test)]
mod tests {
    use core::cell::Cell;

    use super::*;

    struct Counting(Cell<u32>);

    impl Entropy for Counting {
        fn random(&self) -> u32 {
            self.0.set(self.0.get() + 1);
            self.0.get()
        }
    }

    #[test]
    fn a_seed_is_the_first_draw_above_the_second() {
        let seed = seed(&Counting(Cell::new(0)));
        assert_eq!(seed, (1 << 32) | 2);
    }
}
