use crate::settings::DEFAULT_MIN_GAIN;

const BASE_GAIN_FRACTION: f64 = 0.15;
const NEAR_CEILING_FRACTION: f64 = 0.9;

/// The gain a session must show past its base, scaled up for large bases.
///
/// Scaling is capped so large sessions do not get runaway thresholds, but the cap never
/// goes below what the user configured.
pub fn scaled_min_gain(configured: i64, base: i64) -> i64 {
    if base <= 0 {
        return configured;
    }
    let scaled = configured.max((base as f64 * BASE_GAIN_FRACTION) as i64);
    scaled.min(configured.max(DEFAULT_MIN_GAIN * 2))
}

/// Compared as a float, like the Python hook, so a ceiling such as 150001 does not trigger a token early.
pub fn near_ceiling(tokens: i64, ceiling: Option<i64>) -> bool {
    ceiling.is_some_and(|c| c > 0 && tokens as f64 >= c as f64 * NEAR_CEILING_FRACTION)
}

pub fn gain_too_small(tokens: i64, base: i64, min_gain: i64, ceiling: Option<i64>) -> bool {
    !near_ceiling(tokens, ceiling) && tokens - base < min_gain
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn near_ceiling_matches_python_on_a_fractional_ninety_percent() {
        assert!(!near_ceiling(135000, Some(150001)));
        assert!(near_ceiling(135001, Some(150001)));
    }

    #[test]
    fn near_ceiling_needs_a_positive_ceiling() {
        assert!(!near_ceiling(500000, None));
        assert!(!near_ceiling(500000, Some(0)));
    }

    #[test]
    fn configured_min_gain_above_the_cap_is_kept_for_a_session_with_a_base() {
        assert_eq!(scaled_min_gain(100000, 50000), 100000);
    }

    #[test]
    fn large_base_scaling_stops_at_twice_the_default() {
        assert_eq!(
            scaled_min_gain(DEFAULT_MIN_GAIN, 1_000_000),
            DEFAULT_MIN_GAIN * 2
        );
        assert_eq!(scaled_min_gain(DEFAULT_MIN_GAIN, 400000), 60000);
    }

    #[test]
    fn no_base_uses_the_configured_value() {
        assert_eq!(scaled_min_gain(100000, 0), 100000);
        assert_eq!(scaled_min_gain(10000, -5), 10000);
    }

    proptest! {
        #[test]
        fn scaled_min_gain_never_drops_below_configured(configured in 0i64..1_000_000, base in -1000i64..2_000_000) {
            prop_assert!(scaled_min_gain(configured, base) >= configured);
        }

        #[test]
        fn scaled_min_gain_never_exceeds_the_cap(configured in 0i64..1_000_000, base in -1000i64..2_000_000) {
            prop_assert!(scaled_min_gain(configured, base) <= configured.max(DEFAULT_MIN_GAIN * 2));
        }

        #[test]
        fn gain_never_blocks_a_compact_near_the_ceiling(
            ceiling in 1i64..2_000_000,
            extra in 0i64..1_000_000,
            base in 0i64..2_000_000,
            min_gain in 0i64..1_000_000,
        ) {
            let tokens = (ceiling as f64 * NEAR_CEILING_FRACTION).ceil() as i64 + extra;
            prop_assert!(!gain_too_small(tokens, base, min_gain, Some(ceiling)));
        }

        #[test]
        fn enough_gain_never_blocks_a_compact(
            base in 0i64..2_000_000,
            min_gain in 0i64..1_000_000,
            extra in 0i64..1_000_000,
            ceiling in proptest::option::of(0i64..2_000_000),
        ) {
            prop_assert!(!gain_too_small(base + min_gain + extra, base, min_gain, ceiling));
        }

        #[test]
        fn short_gain_blocks_a_compact_below_the_ceiling(
            base in 0i64..500_000,
            min_gain in 1i64..500_000,
            short_by in 1i64..500_000,
        ) {
            let tokens = base + min_gain - short_by.min(min_gain);
            let ceiling = ((tokens + 1) as f64 / NEAR_CEILING_FRACTION) as i64 + 1;
            prop_assert!(gain_too_small(tokens, base, min_gain, Some(ceiling)));
        }
    }
}
