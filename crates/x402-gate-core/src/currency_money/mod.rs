//! USDC fixed-point value types — the gate's only money representation.
//!
//! # No floats, no exceptions
//!
//! This module sits on the money path (T3 discipline): pricing, settlement
//! amounts, and renders are integer minor units (`1 USDC = 1_000_000` minor
//! units, 6 decimal places) bridged into the estate money crate
//! (`decimal-money`, `CurrencyAmount`, `Decimal`-backed) and the ledger's
//! own integer amounts ([`double_entry::money::Amount`]). `f64`/`f32` are
//! denied here by lint (see `clippy.toml` in this directory) — a
//! floating-point cent is a silent leak, not a rounding choice.
//!
//! Rendering is exact: `"0.050000"` for `50_000` minor units, six decimals
//! always, never a float, never a truncated display.

use std::fmt;

use decimal_money::CurrencyAmount;
use rust_decimal::Decimal;

/// USDC settles at six decimal places on Base.
pub const USDC_DECIMAL_PLACES: u32 = 6;

/// Minor units per whole USDC.
pub const MINOR_UNITS_PER_USDC: u64 = 1_000_000;

/// Why an amount could not be represented as USDC minor units.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MinorRangeError {
    /// The count of minor units exceeds what the ledger's `i64` can carry.
    #[error("minor units {0} exceed the ledger's representable range")]
    Overflow(u64),
    /// The string was not a decimal amount with at most six fractional
    /// digits.
    #[error("not a valid USDC decimal amount: {0}")]
    InvalidFormat(String),
}

/// An exact count of USDC minor units.
///
/// Construction is checked so every downstream conversion (ledger `i64`,
/// `Decimal` at scale 6) is infallible; the internal representation is the
/// ledger's own `i64`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UsdcMinor(i64);

impl UsdcMinor {
    /// Wrap a count of minor units, refusing values the ledger cannot carry.
    ///
    /// # Errors
    ///
    /// [`MinorRangeError::Overflow`] when the count exceeds `i64::MAX`.
    pub fn from_minor(minor: u64) -> Result<Self, MinorRangeError> {
        let units = i64::try_from(minor).map_err(|_| MinorRangeError::Overflow(minor))?;
        Ok(Self(units))
    }

    /// The count of minor units.
    #[must_use]
    pub fn minor(self) -> u64 {
        u64::try_from(self.0).unwrap_or(0)
    }

    /// The count of minor units as the ledger's `i64` — infallible by
    /// construction ([`Self::from_minor`] bounds the range).
    #[must_use]
    pub const fn as_i64(self) -> i64 {
        self.0
    }

    /// Zero — a published `$0` product's price (REQ-10: free is a pricing
    /// decision, not a code path).
    #[must_use]
    pub const fn zero() -> Self {
        Self(0)
    }

    /// Whether this is zero.
    #[must_use]
    pub const fn is_zero(self) -> bool {
        self.0 == 0
    }

    /// The exact `Decimal` at scale 6: `"0.050000"` for `50_000` minor units.
    #[must_use]
    pub fn decimal(self) -> Decimal {
        Decimal::from_i128_with_scale(i128::from(self.0), USDC_DECIMAL_PLACES)
    }

    /// The estate money crate's view of the same amount.
    pub fn currency_amount(self) -> CurrencyAmount {
        CurrencyAmount::new(self.decimal(), decimal_money::Currency::USDC)
    }

    /// Exact six-decimal render: `"0.050000"`.
    #[must_use]
    pub fn render(self) -> String {
        let whole = self.0 / i64::try_from(MINOR_UNITS_PER_USDC).unwrap_or(1);
        let frac = self.0 % i64::try_from(MINOR_UNITS_PER_USDC).unwrap_or(1);
        format!("{whole}.{frac:06}")
    }
}

impl fmt::Display for UsdcMinor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.render())
    }
}

impl std::str::FromStr for UsdcMinor {
    type Err = MinorRangeError;

    /// Parse an exact six-decimal render (or any decimal string with at most
    /// six fractional digits) into minor units.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (whole, frac) = match s.split_once('.') {
            Some((w, f)) => (w, f),
            None => (s, ""),
        };
        if frac.len() > USDC_DECIMAL_PLACES as usize {
            return Err(MinorRangeError::InvalidFormat(s.to_string()));
        }
        let whole_units: u64 = whole
            .parse()
            .map_err(|_| MinorRangeError::InvalidFormat(s.to_string()))?;
        let mut frac_units: u64 = if frac.is_empty() {
            0
        } else {
            frac.parse()
                .map_err(|_| MinorRangeError::InvalidFormat(s.to_string()))?
        };
        // Scale the fraction to exactly six digits: "05" means 50_000 minor.
        let frac_digits = u32::try_from(frac.len()).unwrap_or(USDC_DECIMAL_PLACES);
        for _ in 0..(USDC_DECIMAL_PLACES - frac_digits) {
            frac_units = frac_units.saturating_mul(10);
        }
        let minor = whole_units
            .saturating_mul(MINOR_UNITS_PER_USDC)
            .saturating_add(frac_units);
        Self::from_minor(minor)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;

    #[test]
    fn renders_six_decimals_exactly() {
        let price = UsdcMinor::from_minor(50_000).expect("in range");
        assert_eq!(price.render(), "0.050000");
        assert_eq!(price.to_string(), "0.050000");
    }

    #[test]
    fn decimal_matches_minor_units_at_scale_six() {
        let price = UsdcMinor::from_minor(1_234_567).expect("in range");
        let d = price.decimal();
        assert_eq!(d.scale(), USDC_DECIMAL_PLACES);
        assert_eq!(d.to_string(), "1.234567");
    }

    #[test]
    fn currency_amount_is_usdc_and_exact() {
        let price = UsdcMinor::from_minor(50_000).expect("in range");
        let amount = price.currency_amount();
        assert_eq!(amount.currency, decimal_money::Currency::USDC);
        assert_eq!(amount.amount.to_string(), "0.050000");
    }

    #[test]
    fn usdc_currency_parses_and_reports_six_places() {
        let c: decimal_money::Currency = "USDC".parse().expect("USDC parses");
        assert_eq!(c, decimal_money::Currency::USDC);
        assert_eq!(c.decimal_places(), 6);
        assert!(c.is_crypto());
    }

    #[test]
    fn zero_is_zero() {
        let z = UsdcMinor::zero();
        assert!(z.is_zero());
        assert_eq!(z.render(), "0.000000");
    }

    #[test]
    fn parse_roundtrips() {
        let p: UsdcMinor = "0.05".parse().expect("parses");
        assert_eq!(p.minor(), 50_000);
        let p2: UsdcMinor = "1.234567".parse().expect("parses");
        assert_eq!(p2.minor(), 1_234_567);
        assert_eq!(p2.render(), "1.234567");
    }

    #[test]
    fn parse_rejects_more_than_six_places() {
        assert!("0.0500001".parse::<UsdcMinor>().is_err());
        assert!("x".parse::<UsdcMinor>().is_err());
    }

    #[test]
    fn overflow_is_named_not_silent() {
        let huge = u64::MAX;
        assert_eq!(
            UsdcMinor::from_minor(huge),
            Err(MinorRangeError::Overflow(huge))
        );
    }
}
