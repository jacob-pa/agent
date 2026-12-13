use esp_hal::rng::Rng;
use runner_embedded::platform::entropy::Entropy;

// The RNG draws on radio noise, which is there once Wi-Fi is up.
pub struct RadioEntropy;

impl Entropy for RadioEntropy {
    fn random(&self) -> u32 {
        Rng::new().random()
    }
}
