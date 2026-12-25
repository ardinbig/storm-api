//! Exact quantity and CDF amounts for the fuel pilot.
//!
//! Inputs are positive, plain decimal strings. The product is rounded only
//! when computing the posted whole-franc amount; no binary floats are used.

use std::{num::NonZeroI64, str::FromStr};

const LITER_SCALE: u32 = 3;
const PRICE_SCALE: u32 = 6;
const TOTAL_DIVISOR: i128 = 10_i128.pow(LITER_SCALE + PRICE_SCALE);

/// Invalid, unsupported or unrepresentable fuel amounts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FuelAmountError {
    /// Not a positive decimal in the supported scale.
    #[error("expected a positive decimal with at most {scale} fractional digits")]
    InvalidDecimal {
        /// Maximum permitted fractional digits.
        scale: u32,
    },
    /// The amount cannot be represented by the stored integer.
    #[error("fuel amount is outside the supported numeric representation")]
    OutOfRange,
}

/// Positive liters represented exactly as milliliters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Liters(NonZeroI64);

impl Liters {
    /// Returns the exact number of milliliters.
    pub const fn milliliters(self) -> i64 {
        self.0.get()
    }
}

impl FromStr for Liters {
    type Err = FuelAmountError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        parse_positive(input, LITER_SCALE).map(Self)
    }
}

/// Positive CDF per liter, represented as millionths of one franc.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitPriceCdf(NonZeroI64);

impl UnitPriceCdf {
    /// Validates the exact integer representation read from the catalog.
    pub(crate) fn from_micro_cdf(value: i64) -> Option<Self> {
        NonZeroI64::new(value)
            .filter(|micros| micros.get() > 0)
            .map(Self)
    }

    /// Returns the exact number of millionths of a CDF franc per liter.
    pub const fn micro_cdf(self) -> i64 {
        self.0.get()
    }
}

impl FromStr for UnitPriceCdf {
    type Err = FuelAmountError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        parse_positive(input, PRICE_SCALE).map(Self)
    }
}

fn parse_positive(input: &str, scale: u32) -> Result<NonZeroI64, FuelAmountError> {
    let invalid = FuelAmountError::InvalidDecimal { scale };
    let (whole, fraction) = match input.split_once('.') {
        Some((_, "")) => return Err(invalid),
        Some(parts) => parts,
        None => (input, ""),
    };
    if whole.is_empty()
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return Err(invalid);
    }
    let digits = u32::try_from(fraction.len()).map_err(|_| invalid)?;
    if digits > scale {
        return Err(invalid);
    }
    let range = FuelAmountError::OutOfRange;
    let whole = whole.parse::<i64>().map_err(|_| range)?;
    let fraction = if fraction.is_empty() {
        0
    } else {
        fraction.parse::<i64>().map_err(|_| range)?
    };
    let padded_fraction = fraction * 10_i64.pow(scale - digits);
    let units = whole
        .checked_mul(10_i64.pow(scale))
        .and_then(|units| units.checked_add(padded_fraction))
        .ok_or(range)?;
    NonZeroI64::new(units).ok_or(invalid)
}

/// Computes the posted whole-CDF total, rounding a half franc up.
///
/// # Errors
/// Returns [`FuelAmountError::OutOfRange`] if the rounded total does not fit
/// in the persisted signed 64-bit amount. There is no separate business cap.
pub fn total_cdf(liters: Liters, unit_price: UnitPriceCdf) -> Result<i64, FuelAmountError> {
    // Both factors are positive i64s; their product plus half the divisor
    // always fits i128. Only the final conversion can overflow.
    let product = i128::from(liters.milliliters()) * i128::from(unit_price.micro_cdf());
    let total = (product + TOTAL_DIVISOR / 2) / TOTAL_DIVISOR;
    i64::try_from(total).map_err(|_| FuelAmountError::OutOfRange)
}
