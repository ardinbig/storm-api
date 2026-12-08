use storm_api::models::fuel_amount::{Liters, UnitPriceCdf, total_cdf};

#[test]
fn fuel_amounts_parse_without_binary_floating_point() {
    for (input, expected) in [
        ("17.425", 17_425),
        ("1", 1_000),
        ("0.001", 1),
        ("123456789.123", 123_456_789_123),
    ] {
        assert_eq!(input.parse::<Liters>().unwrap().milliliters(), expected);
    }
    for input in [
        "0",
        "0.000",
        "-1",
        "1.0001",
        "1.",
        ".5",
        "1e3",
        " 1",
        "1\n",
        "9223372036854775.808",
    ] {
        assert!(input.parse::<Liters>().is_err(), "{input:?}");
    }
}

#[test]
fn unit_price_preserves_its_fraction_and_rejects_unsupported_inputs() {
    assert_eq!(
        "2900.123456".parse::<UnitPriceCdf>().unwrap().micro_cdf(),
        2_900_123_456
    );
    for input in [
        "0",
        "-1",
        "1.0000001",
        "NaN",
        "inf",
        "1,20",
        "9223372036854.775808",
    ] {
        assert!(input.parse::<UnitPriceCdf>().is_err(), "{input:?}");
    }
}

#[test]
fn posted_total_rounds_half_up_once_to_whole_cdf() {
    for (liters, unit_price, expected) in [
        ("17.425", "2900", 50_533),
        ("1.000", "0.499999", 0),
        ("1.000", "0.500000", 1),
        ("0.001", "0.500000", 0),
        ("1000000.001", "10", 10_000_000),
    ] {
        assert_eq!(
            total_cdf(liters.parse().unwrap(), unit_price.parse().unwrap()).unwrap(),
            expected
        );
    }
    assert!(
        total_cdf(
            "9223372036854775.807".parse().unwrap(),
            "9223372036854.775807".parse().unwrap()
        )
        .is_err()
    );
}
