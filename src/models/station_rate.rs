//! Station-supplied USD display rates. Fuel prices and sales are still CDF.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::errors::AppError;

/// Request for replacing the authenticated station's current display rate.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SetStationRateRequest {
    /// Positive decimal string: CDF for one USD, up to six integer and four fractional digits.
    #[schema(pattern = "^[0-9]{1,6}(\\.[0-9]{1,4})?$", example = "2750.125")]
    pub cdf_per_usd: String,
}

/// Rate returned to a station or one of its agents.
#[derive(Debug, Serialize, ToSchema)]
pub struct StationRate {
    /// CDF for one USD as an exact decimal string; null when no rate applies.
    #[schema(required = true)]
    pub cdf_per_usd: Option<String>,
}

pub(crate) struct CdfPerUsd(String);

impl TryFrom<String> for CdfPerUsd {
    type Error = AppError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let (whole, fraction) = value
            .split_once('.')
            .map_or((value.as_str(), None), |(whole, fraction)| {
                (whole, Some(fraction))
            });
        let digits = |text: &str, max_len| {
            (1..=max_len).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
        };
        if !digits(whole, 6)
            || fraction.is_some_and(|fraction| !digits(fraction, 4))
            || !value.bytes().any(|byte| matches!(byte, b'1'..=b'9'))
        {
            return Err(AppError::BadRequest(
                "cdf_per_usd must be a positive decimal string with up to six integer and four fractional digits".into(),
            ));
        }
        Ok(Self(value))
    }
}

impl CdfPerUsd {
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}
