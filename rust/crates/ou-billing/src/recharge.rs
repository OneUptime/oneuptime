//! A recharge of a project's prepaid balance, as the payment provider is asked for it.

use crate::types::{InvoiceCharge, InvoiceEmailOptions, MarketplaceBalanceType};

/// A recharge of one of a project's prepaid balances, charged to its payment method (#18233).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BalanceRecharge<'a> {
    /// The project.
    pub project_id: &'a str,
    /// Which of its balances.
    pub balance: MarketplaceBalanceType,
    /// Who is charged, how much, and what the invoice says.
    pub charge: InvoiceCharge<'a>,
    /// Who the invoice is sent to, when the project asks for its invoices.
    pub email: InvoiceEmailOptions<'a>,
    /// Whether it fills a low balance up (Auto Recharge, or somebody who saves it) rather than
    /// adding an amount that somebody chose.
    pub fills_low_balance: bool,
}

/// What a recharge that was paid did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BalanceRecharged {
    /// It was charged, and whoever asked for it adds it to the balance.
    Charged,
    /// It was charged and added to the balance.
    Credited {
        /// What was added, in US cents.
        amount_in_cents: i64,
        /// The balance afterwards, in US cents.
        balance_in_cents: i64,
    },
}
