//! Account types for zpay.
//!
//! This module defines the account structure including subscriptions and auto-refill settings.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

// ============================================================================
// Constants
// ============================================================================

/// Default auto-refill trigger threshold in cents ($5).
pub const DEFAULT_AUTO_REFILL_TRIGGER_CENTS: i64 = 500;

/// Default auto-refill amount in cents ($25).
pub const DEFAULT_AUTO_REFILL_AMOUNT_CENTS: i64 = 2500;

/// Pro plan monthly price in cents ($20).
pub const PRO_PLAN_PRICE_CENTS: i64 = 2000;

/// Crusader plan monthly price in cents ($60).
pub const CRUSADER_PLAN_PRICE_CENTS: i64 = 6000;

/// Sage plan monthly price in cents ($200).
pub const SAGE_PLAN_PRICE_CENTS: i64 = 20000;

/// Mortal (free) monthly credit allowance.
pub const MORTAL_PLAN_CREDITS: i64 = 2500;

/// Pro plan monthly credit allowance.
pub const PRO_PLAN_CREDITS: i64 = 5000;

/// Crusader plan monthly credit allowance.
pub const CRUSADER_PLAN_CREDITS: i64 = 12000;

/// Sage plan monthly credit allowance.
pub const SAGE_PLAN_CREDITS: i64 = 40000;

use crate::UserId;

/// A billing account for a user.
///
/// The account tracks credit balance, subscription status, and integration IDs
/// for external services (Lago, Stripe).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account {
    /// The user ID (from Zero-ID).
    pub user_id: UserId,

    /// Current Z Credit balance in cents.
    /// 1 Z Credit = $0.01 = 1 cent.
    pub balance_cents: i64,

    /// Lifetime credits purchased (in cents).
    pub lifetime_purchased_cents: i64,

    /// Lifetime credits granted from subscriptions (in cents).
    pub lifetime_granted_cents: i64,

    /// Lifetime credits used (in cents).
    pub lifetime_used_cents: i64,

    /// Current subscription, if any.
    pub subscription: Option<Subscription>,

    /// Auto-refill configuration, if enabled.
    pub auto_refill: Option<AutoRefill>,

    /// Lago customer ID for usage reporting.
    pub lago_customer_id: Option<String>,

    /// Stripe customer ID for payments.
    pub stripe_customer_id: Option<String>,

    /// Whether this user has a ZERO Pro subscription (ecosystem membership).
    /// Set during signup grant, used for daily credit boost.
    #[serde(default)]
    pub is_zero_pro: bool,

    /// The user ID of who referred this user (set during signup grant).
    /// Used to grant referral credits when the user subscribes to a paid plan.
    #[serde(default)]
    pub referred_by: Option<String>,

    /// When the one-time signup credit grant was issued (None = not yet granted).
    pub signup_grant_at: Option<DateTime<Utc>>,

    /// When daily credits were last granted (None = never).
    pub last_daily_grant_at: Option<DateTime<Utc>>,

    /// When monthly credit allowance was last granted (None = never).
    pub last_monthly_grant_at: Option<DateTime<Utc>>,

    /// When the account was created.
    pub created_at: DateTime<Utc>,

    /// When the account was last updated.
    pub updated_at: DateTime<Utc>,
}

impl Account {
    /// Create a new account with zero balance.
    #[must_use]
    pub fn new(user_id: UserId) -> Self {
        let now = Utc::now();
        Self {
            user_id,
            balance_cents: 0,
            lifetime_purchased_cents: 0,
            lifetime_granted_cents: 0,
            lifetime_used_cents: 0,
            subscription: None,
            auto_refill: None,
            lago_customer_id: None,
            stripe_customer_id: None,
            is_zero_pro: false,
            referred_by: None,
            signup_grant_at: None,
            last_daily_grant_at: None,
            last_monthly_grant_at: None,
            created_at: now,
            updated_at: now,
        }
    }

    /// Check if the account has sufficient credits for a deduction.
    #[must_use]
    pub fn has_sufficient_credits(&self, amount_cents: i64) -> bool {
        self.balance_cents >= amount_cents
    }

    /// Get the current plan (Free if no subscription).
    #[must_use]
    pub fn current_plan(&self) -> Plan {
        self.subscription
            .as_ref()
            .map_or(Plan::Mortal, |s| s.plan.normalized())
    }

    /// Check if the account has an active subscription.
    #[must_use]
    pub fn has_active_subscription(&self) -> bool {
        self.subscription
            .as_ref()
            .is_some_and(|s| s.status == SubscriptionStatus::Active)
    }
}

/// The account fields a writer may set on an existing account.
///
/// A patch names only the fields it changes; `None` leaves a field as stored.
/// It has no balance or lifetime-total fields: those change only through the
/// store's atomic credit and usage operations, so applying a patch built from
/// a stale copy of the account can never undo a concurrent grant or charge.
///
/// Fields that can be cleared use a nested `Option`: `Some(None)` clears the
/// field, `Some(Some(value))` sets it.
#[derive(Debug, Clone, Default)]
pub struct AccountPatch {
    /// Replace or clear the subscription.
    pub subscription: Option<Option<Subscription>>,
    /// Replace or clear the auto-refill settings.
    pub auto_refill: Option<Option<AutoRefill>>,
    /// Set the Lago customer ID.
    pub lago_customer_id: Option<String>,
    /// Set the Stripe customer ID.
    pub stripe_customer_id: Option<String>,
    /// Set the ZERO Pro flag.
    pub is_zero_pro: Option<bool>,
    /// Replace or clear the referring user.
    pub referred_by: Option<Option<String>>,
    /// Stamp the signup grant.
    pub signup_grant_at: Option<DateTime<Utc>>,
    /// Stamp the latest daily grant.
    pub last_daily_grant_at: Option<DateTime<Utc>>,
    /// Stamp the latest monthly allowance.
    pub last_monthly_grant_at: Option<DateTime<Utc>>,
}

impl AccountPatch {
    /// Apply the patch to `account` and set its `updated_at` to `now`.
    ///
    /// Balance and lifetime totals are left untouched.
    pub fn apply(&self, account: &mut Account, now: DateTime<Utc>) {
        if let Some(subscription) = &self.subscription {
            account.subscription.clone_from(subscription);
        }
        if let Some(auto_refill) = &self.auto_refill {
            account.auto_refill.clone_from(auto_refill);
        }
        if let Some(id) = &self.lago_customer_id {
            account.lago_customer_id = Some(id.clone());
        }
        if let Some(id) = &self.stripe_customer_id {
            account.stripe_customer_id = Some(id.clone());
        }
        if let Some(is_zero_pro) = self.is_zero_pro {
            account.is_zero_pro = is_zero_pro;
        }
        if let Some(referred_by) = &self.referred_by {
            account.referred_by.clone_from(referred_by);
        }
        if let Some(at) = self.signup_grant_at {
            account.signup_grant_at = Some(at);
        }
        if let Some(at) = self.last_daily_grant_at {
            account.last_daily_grant_at = Some(at);
        }
        if let Some(at) = self.last_monthly_grant_at {
            account.last_monthly_grant_at = Some(at);
        }
        account.updated_at = now;
    }
}

/// A subscription to a billing plan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Subscription {
    /// The subscription plan.
    pub plan: Plan,

    /// Current status of the subscription.
    pub status: SubscriptionStatus,

    /// Start of the current billing period.
    pub current_period_start: DateTime<Utc>,

    /// End of the current billing period.
    pub current_period_end: DateTime<Utc>,

    /// Lago subscription ID (legacy).
    #[serde(default)]
    pub lago_subscription_id: String,

    /// Stripe subscription ID (direct Stripe subscriptions).
    #[serde(default)]
    pub stripe_subscription_id: Option<String>,

    /// When the subscription was created.
    pub created_at: DateTime<Utc>,
}

/// Available billing plans.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Plan {
    /// Mortal (free) tier: $0/month, 2500 credits/month, pay-as-you-go.
    Mortal,

    /// Pro plan: $20/month, 5000 credits/month.
    Pro,

    /// Crusader plan: $60/month, 12000 credits/month.
    Crusader,

    /// Sage plan: $200/month, 40000 credits/month.
    Sage,

    // Legacy variants for backwards compatibility with existing serialized data.
    // These deserialize correctly but map to the equivalent new tier.

    /// Legacy: maps to Mortal.
    #[serde(alias = "free")]
    Free,

    /// Legacy: maps to Pro.
    #[serde(alias = "standard")]
    Standard,

    /// Legacy: maps to Sage.
    #[serde(alias = "enterprise")]
    Enterprise,
}

impl Plan {
    /// Normalize legacy plan variants to current tier names.
    #[must_use]
    pub fn normalized(&self) -> Self {
        match self {
            Self::Free => Self::Mortal,
            Self::Standard => Self::Pro,
            Self::Enterprise => Self::Sage,
            other => other.clone(),
        }
    }

    /// Get the monthly credit allowance for this plan.
    #[must_use]
    pub fn monthly_credits(&self) -> i64 {
        match self.normalized() {
            Self::Mortal | Self::Free | Self::Standard | Self::Enterprise => MORTAL_PLAN_CREDITS,
            Self::Pro => PRO_PLAN_CREDITS,
            Self::Crusader => CRUSADER_PLAN_CREDITS,
            Self::Sage => SAGE_PLAN_CREDITS,
        }
    }

    /// Get the monthly price in cents.
    #[must_use]
    pub fn monthly_price_cents(&self) -> i64 {
        match self.normalized() {
            Self::Mortal | Self::Free | Self::Standard | Self::Enterprise => 0,
            Self::Pro => PRO_PLAN_PRICE_CENTS,
            Self::Crusader => CRUSADER_PLAN_PRICE_CENTS,
            Self::Sage => SAGE_PLAN_PRICE_CENTS,
        }
    }
}

/// Status of a subscription.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubscriptionStatus {
    /// Subscription is active.
    Active,

    /// Subscription was cancelled (still active until period end).
    Cancelled,

    /// Payment failed, subscription is past due.
    PastDue,
}

/// Auto-refill configuration.
///
/// When enabled, the system will automatically purchase credits
/// when the balance drops below the threshold.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutoRefill {
    /// Whether auto-refill is enabled.
    pub enabled: bool,

    /// Trigger refill when balance drops below this amount (in cents).
    pub trigger_below_cents: i64,

    /// Amount to refill (in cents).
    pub refill_amount_cents: i64,
}

impl Default for AutoRefill {
    fn default() -> Self {
        Self {
            enabled: false,
            trigger_below_cents: DEFAULT_AUTO_REFILL_TRIGGER_CENTS,
            refill_amount_cents: DEFAULT_AUTO_REFILL_AMOUNT_CENTS,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_account_has_zero_balance() {
        let user_id = UserId::generate();
        let account = Account::new(user_id);
        assert_eq!(account.balance_cents, 0);
        assert_eq!(account.lifetime_purchased_cents, 0);
        assert_eq!(account.lifetime_used_cents, 0);
        assert!(account.subscription.is_none());
    }

    #[test]
    fn account_sufficient_credits() {
        let user_id = UserId::generate();
        let mut account = Account::new(user_id);
        account.balance_cents = 1000;

        assert!(account.has_sufficient_credits(500));
        assert!(account.has_sufficient_credits(1000));
        assert!(!account.has_sufficient_credits(1001));
    }

    #[test]
    fn patch_sets_named_fields_and_never_money() {
        let mut account = Account::new(UserId::generate());
        account.balance_cents = 700;
        account.lifetime_purchased_cents = 300;
        account.lifetime_granted_cents = 500;
        account.lifetime_used_cents = 100;
        account.lago_customer_id = Some("lago_kept".into());
        account.referred_by = Some("inviter".into());
        let now = Utc::now();

        AccountPatch {
            auto_refill: Some(Some(AutoRefill::default())),
            stripe_customer_id: Some("cus_new".into()),
            is_zero_pro: Some(true),
            referred_by: Some(None),
            last_daily_grant_at: Some(now),
            ..AccountPatch::default()
        }
        .apply(&mut account, now);

        assert_eq!(
            (
                account.balance_cents,
                account.lifetime_purchased_cents,
                account.lifetime_granted_cents,
                account.lifetime_used_cents,
            ),
            (700, 300, 500, 100)
        );
        assert!(account.auto_refill.is_some());
        assert_eq!(account.stripe_customer_id.as_deref(), Some("cus_new"));
        assert_eq!(account.lago_customer_id.as_deref(), Some("lago_kept"));
        assert!(account.is_zero_pro);
        assert_eq!(account.referred_by, None);
        assert_eq!(account.last_daily_grant_at, Some(now));
        assert_eq!(account.signup_grant_at, None);
        assert_eq!(account.updated_at, now);
    }

    #[test]
    fn plan_monthly_credits() {
        assert_eq!(Plan::Mortal.monthly_credits(), 2500);
        assert_eq!(Plan::Pro.monthly_credits(), 5000);
        assert_eq!(Plan::Crusader.monthly_credits(), 12000);
        assert_eq!(Plan::Sage.monthly_credits(), 40000);
    }

    #[test]
    fn legacy_plan_normalization() {
        assert_eq!(Plan::Free.normalized(), Plan::Mortal);
        assert_eq!(Plan::Standard.normalized(), Plan::Pro);
        assert_eq!(Plan::Enterprise.normalized(), Plan::Sage);
        // Legacy plans have same credits as their normalized equivalents
        assert_eq!(Plan::Free.monthly_credits(), Plan::Mortal.monthly_credits());
        assert_eq!(Plan::Standard.monthly_credits(), Plan::Pro.monthly_credits());
    }
}
