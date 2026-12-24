//! The product catalog — S1/S2 artifact ids with per-call USDC prices.
//!
//! The catalog is an [`estate_data_kit::EstateData`] envelope, kind
//! `x402gate.catalog.v1`: loaders reject wrong `fmt`/`kind` and newer `ver`,
//! writes are atomic (tmp+rename via the kit), and the payload maps are
//! `BTreeMap` so equal state equals equal bytes. The catalog endpoint is
//! public and unauthenticated; previews are marketing copy, not a free
//! sample path (REQ-10).

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use estate_data_kit::EstateData;
use serde::Deserialize;
use serde::Serializer;
use serde::de::Deserializer;

/// The envelope kind every catalog file carries.
pub const CATALOG_KIND: &str = "x402gate.catalog.v1";

/// Why a catalog could not be loaded, built, or saved.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CatalogError {
    /// The envelope or payload was rejected (wrong kind, newer version,
    /// corrupt bytes) — state loss is loud, never silent.
    #[error("catalog rejected: {0}")]
    Rejected(String),
    /// A product entry violated its grammar or range.
    #[error("invalid product `{id}`: {reason}")]
    InvalidProduct {
        /// The offending product id.
        id: String,
        /// What was wrong.
        reason: String,
    },
    /// Reading or writing the file failed.
    #[error("catalog io failed: {0}")]
    Io(String),
}

impl From<estate_data_kit::DataFmtError> for CatalogError {
    fn from(err: estate_data_kit::DataFmtError) -> Self {
        Self::Rejected(err.to_string())
    }
}

/// A product identifier: a digest id or audit report id (`DESIGN.md §1`
/// `repo/path` pointers resolve outside the gate).
///
/// Grammar: 1..=64 chars of lowercase ASCII alphanumerics with `.`/`-`
/// separators inside. The grammar keeps ids valid both as a
/// [`double_entry::ProductTag`] slug (product dimension, REQ-6) and inside
/// the revenue-account id `rev.x402.<id>`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProductId(String);

impl ProductId {
    /// Maximum id length.
    pub const MAX_LEN: usize = 64;

    /// Validate and wrap an id.
    ///
    /// # Errors
    ///
    /// [`CatalogError::InvalidProduct`] when the string breaks the grammar.
    pub fn parse(raw: &str) -> Result<Self, CatalogError> {
        let fail = |reason: &str| CatalogError::InvalidProduct {
            id: raw.to_string(),
            reason: reason.to_string(),
        };
        if raw.is_empty() || raw.len() > Self::MAX_LEN {
            return Err(fail("id must be 1..=64 characters"));
        }
        if !raw
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-')
        {
            return Err(fail("id allows only lowercase a-z, 0-9, '.', '-'"));
        }
        if raw.starts_with('.') || raw.starts_with('-') || raw.ends_with('.') || raw.ends_with('-')
        {
            return Err(fail("id must not start or end with '.' or '-'"));
        }
        if raw.contains("..") {
            return Err(fail("id must not contain '..'"));
        }
        Ok(Self(raw.to_string()))
    }

    /// The id as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for ProductId {
    type Err = CatalogError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl fmt::Display for ProductId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl serde::Serialize for ProductId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ProductId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// One paid artifact in the catalog.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Product {
    /// The product id (digest or audit report id).
    pub id: ProductId,
    /// Human title, reused as the 402 requirement description.
    pub title: String,
    /// Per-call price in USDC minor units (6 dp). `0` is allowed: a free
    /// sample is a pricing decision (REQ-10), not a code path.
    pub price_minor: u64,
    /// The artifact pointer, relative to the gate's artifact root
    /// (`repo/path`-resolvable per DESIGN.md §1).
    pub artifact_path: String,
    /// Optional free-form public preview shown on the catalog.
    pub preview: Option<String>,
}

/// The catalog: products keyed by id, in a `BTreeMap` for deterministic
/// serialization.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Catalog {
    products: BTreeMap<ProductId, Product>,
}

impl EstateData for Catalog {
    const KIND: &'static str = CATALOG_KIND;
}

impl Catalog {
    /// Build a catalog from products, validating each entry.
    ///
    /// # Errors
    ///
    /// [`CatalogError::InvalidProduct`] when an entry breaks its grammar or
    /// its price is not representable in ledger minor units.
    pub fn new(products: BTreeMap<ProductId, Product>) -> Result<Self, CatalogError> {
        for product in products.values() {
            let price =
                crate::currency_money::UsdcMinor::from_minor(product.price_minor).map_err(|e| {
                    CatalogError::InvalidProduct {
                        id: product.id.to_string(),
                        reason: e.to_string(),
                    }
                })?;
            if product.title.is_empty() {
                return Err(CatalogError::InvalidProduct {
                    id: product.id.to_string(),
                    reason: "title must not be empty".to_string(),
                });
            }
            if product.artifact_path.starts_with('/') || product.artifact_path.contains("..") {
                return Err(CatalogError::InvalidProduct {
                    id: product.id.to_string(),
                    reason: "artifact_path must be relative to the artifact root".to_string(),
                });
            }
            let _ = price; // range-checked above
        }
        Ok(Self { products })
    }

    /// Load from an `estate.data` envelope file; `Ok(None)` when absent.
    ///
    /// # Errors
    ///
    /// [`CatalogError::Rejected`] for wrong `fmt`/`kind`, newer `ver`, or
    /// corrupt payloads — wrong kind is rejected, never tolerated (REQ-4).
    pub fn load(path: &std::path::Path) -> Result<Option<Self>, CatalogError> {
        EstateData::load(path).map_err(CatalogError::from)
    }

    /// Save atomically with a caller-chosen stamp (deterministic bytes).
    ///
    /// # Errors
    ///
    /// [`CatalogError`] on serialization or write failure.
    pub fn save_with_stamp(
        &self,
        path: &std::path::Path,
        updated_at: &str,
    ) -> Result<(), CatalogError> {
        estate_data_kit::save_with_stamp(path, Self::KIND, self, updated_at)
            .map_err(CatalogError::from)
    }

    /// The product with `id`, or `None` — the 404 path for unknown ids.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&Product> {
        self.products.get(&ProductId(
            id.to_string(), // lookup without re-validating: only exact matches count
        ))
    }

    /// All products, sorted by id.
    pub fn products(&self) -> impl Iterator<Item = &Product> {
        self.products.values()
    }

    /// How many products are published.
    #[must_use]
    pub fn len(&self) -> usize {
        self.products.len()
    }

    /// Whether the catalog is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.products.is_empty()
    }

    /// Stable content hash of the catalog (blake3 hex of canonical JSON) —
    /// surfaced on `/healthz` (REQ-11).
    #[must_use]
    pub fn hash(&self) -> String {
        let bytes = serde_json::to_vec(&self.products).unwrap_or_else(|_| Vec::new());
        format!("blake3:{}", blake3::hash(&bytes).to_hex())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;

    fn product(id: &str, price_minor: u64) -> Product {
        Product {
            id: ProductId::parse(id).expect("valid id"),
            title: format!("Artifact {id}"),
            price_minor,
            artifact_path: format!("digests/{id}.json"),
            preview: None,
        }
    }

    #[test]
    fn wrong_kind_is_rejected() {
        let dir = std::env::temp_dir().join(format!("x402-catalog-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("tmp dir");
        let path = dir.join("catalog.json");
        let body = r#"{"fmt":"estate.data","ver":1,"kind":"someone.elses.kind","updated_at":"2026-01-01T00:00:00Z","data":{}}"#;
        std::fs::write(&path, body).expect("write");
        let err = Catalog::load(&path).expect_err("wrong kind must be rejected");
        assert!(err.to_string().contains("kind"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn newer_version_is_rejected() {
        let dir = std::env::temp_dir().join(format!("x402-catalog-newer-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("tmp dir");
        let path = dir.join("catalog.json");
        let body = r#"{"fmt":"estate.data","ver":99,"kind":"x402gate.catalog.v1","updated_at":"","data":{}}"#;
        std::fs::write(&path, body).expect("write");
        assert!(Catalog::load(&path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn not_estate_data_is_rejected() {
        let dir = std::env::temp_dir().join(format!("x402-catalog-bare-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("tmp dir");
        let path = dir.join("catalog.json");
        std::fs::write(&path, r#"{"products":{}}"#).expect("write");
        assert!(Catalog::load(&path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn roundtrip_is_deterministic() {
        let mut products = BTreeMap::new();
        let a = product("digest.weekly", 50_000);
        products.insert(a.id.clone(), a);
        let b = product("report.audit-q4", 0);
        products.insert(b.id.clone(), b);
        let catalog = Catalog::new(products).expect("valid");

        let dir = std::env::temp_dir().join(format!("x402-catalog-rt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("tmp dir");
        let path = dir.join("catalog.json");
        catalog
            .save_with_stamp(&path, "2026-12-24T00:00:00Z")
            .expect("save");
        let loaded = Catalog::load(&path).expect("load").expect("present");
        assert_eq!(loaded, catalog);
        // Deterministic bytes: same stamp, same bytes.
        let path2 = dir.join("catalog2.json");
        catalog
            .save_with_stamp(&path2, "2026-12-24T00:00:00Z")
            .expect("save");
        assert_eq!(
            std::fs::read(&path).expect("read"),
            std::fs::read(&path2).expect("read")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_product_is_none() {
        let catalog = Catalog::default();
        assert!(catalog.get("digest.weekly").is_none());
    }

    #[test]
    fn price_renders_six_decimals() {
        let mut products = BTreeMap::new();
        let p = product("digest.weekly", 50_000);
        products.insert(p.id.clone(), p);
        let catalog = Catalog::new(products).expect("valid");
        let found = catalog.get("digest.weekly").expect("present");
        let price =
            crate::currency_money::UsdcMinor::from_minor(found.price_minor).expect("in range");
        assert_eq!(price.render(), "0.050000");
    }

    #[test]
    fn id_grammar_is_enforced() {
        assert!(ProductId::parse("digest.weekly").is_ok());
        assert!(ProductId::parse("digest..weekly").is_err());
        assert!(ProductId::parse("-lead").is_err());
        assert!(ProductId::parse("Big").is_err());
        assert!(ProductId::parse("").is_err());
    }

    #[test]
    fn invalid_product_price_rejected_at_build() {
        let mut products = BTreeMap::new();
        let mut p = product("digest.weekly", 50_000);
        p.price_minor = u64::MAX;
        products.insert(p.id.clone(), p);
        assert!(Catalog::new(products).is_err());
    }

    #[test]
    fn hash_is_stable_per_content() {
        let mut products = BTreeMap::new();
        let p = product("digest.weekly", 50_000);
        products.insert(p.id.clone(), p);
        let c1 = Catalog::new(products.clone()).expect("valid");
        let c2 = Catalog::new(products).expect("valid");
        assert_eq!(c1.hash(), c2.hash());
    }
}
