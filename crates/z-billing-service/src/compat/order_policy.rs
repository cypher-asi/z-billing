//! Order rules from EXP148: `src/routes/orders.ts:9–157`, `controllers/order-data.ts`,
//! and `db/schema.ts:219–247`. No order row or HTTP payload is modeled here.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum OrderProduct {
    Vehicle,
    Pack,
    Store,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum OrderStatus {
    Paid,
    Undelivered,
    Delivered,
    RefundFailed,
    Refunded,
}

impl OrderStatus {
    pub(crate) fn rank(self) -> u8 {
        match self {
            Self::Paid => 0,
            Self::Undelivered => 1,
            Self::Delivered | Self::RefundFailed => 2,
            Self::Refunded => 3,
        }
    }

    pub(crate) fn allows_update_to(self, next: Self) -> bool {
        self.rank() <= next.rank()
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum OrderFilter<'a> {
    User(&'a str),
    Wallet(String),
    Status(OrderStatus),
}

/// Returns `None` when the required list filter is missing.
pub(crate) fn select_filter<'a>(
    user: Option<&'a str>,
    wallet: Option<&str>,
    status: Option<OrderStatus>,
) -> Option<OrderFilter<'a>> {
    if let Some(user) = user {
        Some(OrderFilter::User(user))
    } else if let Some(wallet) = wallet {
        Some(OrderFilter::Wallet(wallet.to_lowercase()))
    } else {
        status.map(OrderFilter::Status)
    }
}

pub(crate) fn list_limit(requested: Option<usize>) -> usize {
    requested.unwrap_or(100).min(500)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_wire_names<T>(cases: &[(T, &str)])
    where
        T: Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
    {
        for (value, name) in cases {
            let json = serde_json::json!(name);
            assert_eq!(serde_json::to_value(value).unwrap(), json);
            assert_eq!(&serde_json::from_value::<T>(json).unwrap(), value);
        }
        assert!(serde_json::from_value::<T>(serde_json::json!("unknown")).is_err());
    }

    #[test]
    fn product_and_status_wire_names() {
        use OrderProduct::*;
        use OrderStatus::*;
        check_wire_names(&[(Vehicle, "vehicle"), (Pack, "pack"), (Store, "store")]);
        check_wire_names(&[
            (Paid, "paid"),
            (Undelivered, "undelivered"),
            (Delivered, "delivered"),
            (RefundFailed, "refund_failed"),
            (Refunded, "refunded"),
        ]);
    }

    #[test]
    fn updates_allow_same_or_higher_rank() {
        use OrderStatus::*;
        let ranks = [
            (Paid, 0),
            (Undelivered, 1),
            (Delivered, 2),
            (RefundFailed, 2),
            (Refunded, 3),
        ];
        for (current, from) in ranks {
            for (next, to) in ranks {
                assert_eq!(
                    current.allows_update_to(next),
                    from <= to,
                    "{current:?} -> {next:?}"
                );
            }
        }
    }

    #[test]
    fn list_selects_first_available_filter() {
        let user = Some("UserA");
        let wallet = Some("0xAbCd");
        let status = Some(OrderStatus::Paid);
        assert_eq!(
            select_filter(user, wallet, status),
            Some(OrderFilter::User("UserA"))
        );
        assert_eq!(
            select_filter(None, wallet, status),
            Some(OrderFilter::Wallet("0xabcd".into()))
        );
        assert_eq!(
            select_filter(None, None, status),
            Some(OrderFilter::Status(OrderStatus::Paid))
        );
        assert_eq!(select_filter(None, None, None), None);
    }

    #[test]
    fn list_limit_defaults_and_caps() {
        assert_eq!(list_limit(None), 100);
        assert_eq!(list_limit(Some(25)), 25);
        assert_eq!(list_limit(Some(500)), 500);
        assert_eq!(list_limit(Some(501)), 500);
    }
}
