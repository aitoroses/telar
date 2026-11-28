#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use proptest::test_runner::RngSeed;
    use telar_core::protocol::{JsonNumber, canonicalize_json, parse_exact_json};

    #[derive(Debug, PartialEq, Eq)]
    enum Decimal {
        Zero,
        NonZero { neg: bool, sig: String, exp: i64 },
    }

    fn decimal(text: &str) -> Decimal {
        let (neg, body) = text
            .strip_prefix('-')
            .map_or((false, text), |rest| (true, rest));
        let (mantissa, exp) = body.split_once(['e', 'E']).unwrap_or((body, "0"));
        let exp: i64 = exp.parse().unwrap();
        let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        let digits = format!("{int}{frac}");
        let trimmed = digits.trim_start_matches('0');
        if trimmed.is_empty() {
            return Decimal::Zero;
        }
        let lead = i64::try_from(digits.len().saturating_sub(trimmed.len())).unwrap();
        let int_len = i64::try_from(int.len()).unwrap();
        Decimal::NonZero {
            neg,
            sig: trimmed.trim_end_matches('0').to_owned(),
            exp: int_len
                .saturating_sub(1)
                .saturating_sub(lead)
                .saturating_add(exp),
        }
    }

    fn canonical(x: f64) -> String {
        let shortest = format!("{x:e}");
        let digits = shortest.split('e').next().unwrap_or_default();
        let count = digits.chars().filter(char::is_ascii_digit).count();
        format!("{x:.prec$e}", prec = count.saturating_sub(1))
    }

    fn admitted_by_rule(text: &str) -> bool {
        let Ok(x) = text.parse::<f64>() else {
            return false;
        };
        x.is_finite() && decimal(text) == decimal(&canonical(x))
    }

    fn same_double(a: f64, b: f64) -> bool {
        a.to_bits() == b.to_bits() || (a == 0.0 && b == 0.0)
    }

    fn config() -> ProptestConfig {
        ProptestConfig {
            cases: 4_096,
            failure_persistence: None,
            rng_seed: RngSeed::Fixed(0x7e1a_2026),
            ..ProptestConfig::default()
        }
    }

    fn finite_double() -> impl Strategy<Value = f64> {
        any::<u64>()
            .prop_map(f64::from_bits)
            .prop_filter("finite", |x| x.is_finite())
    }

    proptest! {
        #![proptest_config(config())]

        #[test]
        fn a_number_is_admitted_iff_it_is_the_decimal_of_its_shortest_double(
            text in "-?(0|[1-9][0-9]{0,24})(\\.[0-9]{1,24})?([eE][+-]?[0-9]{1,3})?"
        ) {
            let admitted = JsonNumber::parse(&text).is_ok();
            prop_assert_eq!(admitted, admitted_by_rule(&text), "text {}", text);
        }

        #[test]
        fn every_double_is_admitted_in_canonical_form_and_refused_with_extra_digits(x in finite_double()) {
            let shortest = canonical(x);
            let (mantissa, exp) = shortest.split_once('e').unwrap();
            let point = if mantissa.contains('.') { "" } else { "." };
            for text in [shortest.clone(), format!("{mantissa}{point}000e{exp}")] {
                let num = JsonNumber::parse(&text);
                prop_assert!(num.is_ok(), "shortest text {} refused", text);
                prop_assert!(same_double(num.unwrap().as_f64(), x), "text {}", text);
            }
            let longer = format!("{mantissa}{point}00000000000000000001e{exp}");
            if x != 0.0 && longer.parse::<f64>().is_ok_and(|y| same_double(x, y)) {
                prop_assert!(JsonNumber::parse(&longer).is_err(), "longer text {} admitted", longer);
            }
        }

        #[test]
        fn an_admitted_number_reads_back_the_same_after_writing_and_canonical_hashing(
            text in "-?(0|[1-9][0-9]{0,16})(\\.[0-9]{1,16})?([eE][+-]?[0-9]{1,3})?"
        ) {
            let Ok(value) = parse_exact_json(&text) else { return Ok(()) };
            let written = parse_exact_json(&value.to_json_string()).unwrap();
            prop_assert_eq!(&written, &value);
            let canonical = canonicalize_json(&value.to_value()).unwrap();
            let hashed = parse_exact_json(&canonical).unwrap();
            let (Some(a), Some(b)) = (hashed.as_number(), value.as_number()) else {
                return Err(TestCaseError::fail(format!("{text} did not stay a number")));
            };
            prop_assert_eq!(decimal(a.as_str()), decimal(b.as_str()), "text {}", text);
        }
    }
}
