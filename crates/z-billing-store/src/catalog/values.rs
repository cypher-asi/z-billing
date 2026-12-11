//! Validated catalog values. Each is parsed once, at the boundary, and stored
//! in the same form; the rules match the CHECK constraints of migration 0018.

use std::fmt;

use serde::{Deserialize, Serialize};

/// A catalog value that breaks its rule.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid {what}: {rule}")]
pub struct InvalidCatalogValue {
    /// Which value, e.g. `slug`.
    pub what: &'static str,
    /// The rule it breaks.
    pub rule: &'static str,
}

/// Defines a string newtype checked by `$check` on every construction.
macro_rules! checked_string {
    ($(#[$doc:meta])* $name:ident, $what:literal, $rule:literal, $check:expr) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            #[doc = concat!("Parse a ", $what, ": ", $rule, ".")]
            ///
            /// # Errors
            /// Returns [`InvalidCatalogValue`] when the rule is broken.
            pub fn parse(raw: &str) -> Result<Self, InvalidCatalogValue> {
                let check: fn(&str) -> bool = $check;
                if check(raw) {
                    Ok(Self(raw.to_owned()))
                } else {
                    Err(InvalidCatalogValue { what: $what, rule: $rule })
                }
            }

            /// The value as stored.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = InvalidCatalogValue;

            fn try_from(raw: String) -> Result<Self, Self::Error> {
                Self::parse(&raw)
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> Self {
                value.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

checked_string!(
    /// The address of a project or product, e.g. `zero-pro`.
    Slug,
    "slug",
    "1 to 64 lowercase letters and digits in words joined by single hyphens",
    |raw| {
        raw.len() <= 64
            && raw.split('-').all(|word| {
                !word.is_empty()
                    && word
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            })
    }
);

checked_string!(
    /// The key of a product type, e.g. `auto_buy`.
    ProductTypeKey,
    "product type key",
    "a lowercase letter, then up to 63 lowercase letters, digits or underscores",
    |raw| {
        raw.len() <= 64
            && raw.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
            && raw
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    }
);

checked_string!(
    /// The discriminator value of a product link, e.g. `STRIPE_PRICE_PRO`.
    LinkKey,
    "link key",
    "1 to 255 bytes, no surrounding spaces or control characters",
    |raw| {
        !raw.is_empty()
            && raw.len() <= 255
            && raw.trim() == raw
            && !raw.chars().any(char::is_control)
    }
);

checked_string!(
    /// A display name, e.g. `ZERO Pro`.
    Name,
    "name",
    "1 to 200 characters, no surrounding spaces or control characters",
    |raw| {
        !raw.is_empty()
            && raw.chars().count() <= 200
            && raw.trim() == raw
            && !raw.chars().any(char::is_control)
    }
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_are_lowercase_words_joined_by_hyphens() {
        let long = "a".repeat(65);
        for (raw, valid) in [
            ("zero", true),
            ("zero-pro", true),
            ("wilder-packs-2", true),
            ("", false),
            ("Zero", false),
            ("zero_pro", false),
            ("-zero", false),
            ("zero-", false),
            ("zero--pro", false),
            ("zero pro", false),
            (long.as_str(), false),
        ] {
            assert_eq!(Slug::parse(raw).is_ok(), valid, "{raw:?}");
        }
    }

    #[test]
    fn product_type_keys_start_with_a_letter() {
        for (raw, valid) in [
            ("one_time", true),
            ("auto_buy", true),
            ("x2", true),
            ("", false),
            ("2x", false),
            ("_x", false),
            ("Auto", false),
            ("auto-buy", false),
        ] {
            assert_eq!(ProductTypeKey::parse(raw).is_ok(), valid, "{raw:?}");
        }
    }

    #[test]
    fn names_and_keys_refuse_blank_padded_or_control_text() {
        for raw in ["", " ZERO", "ZERO ", "ZE\nRO"] {
            assert!(Name::parse(raw).is_err(), "{raw:?}");
            assert!(LinkKey::parse(raw).is_err(), "{raw:?}");
        }
        assert!(Name::parse("ZERO Pro").is_ok());
        assert!(LinkKey::parse("STRIPE_PRICE_PRO").is_ok());
        assert!(Name::parse(&"é".repeat(200)).is_ok());
        assert!(Name::parse(&"é".repeat(201)).is_err());
    }

    #[test]
    fn values_deserialize_only_when_valid() {
        assert_eq!(
            serde_json::from_str::<Slug>("\"zero-pro\"")
                .unwrap()
                .as_str(),
            "zero-pro"
        );
        assert!(serde_json::from_str::<Slug>("\"Zero Pro\"").is_err());
        assert_eq!(
            serde_json::to_string(&Slug::parse("zero").unwrap()).unwrap(),
            "\"zero\""
        );
    }
}
