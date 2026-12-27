//! The emails with a project's invoices (`Invoice.hbs`), for a project that has them sent
//! (`Project.sendInvoicesByEmail`). Each invoice is emailed once: that of a balance recharge when
//! the recharge is added to its balance ([`super::balance_recharges`]), and any other when Stripe
//! finalizes it.

use super::{amount_in_major_units, parse_email_list, BillingMailer};
use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};
use sqlx::PgConnection;
use std::sync::Arc;
use uuid::Uuid;

/// What an email says of an invoice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EmailedInvoice {
    /// Its id at Stripe (`in_...`).
    pub(crate) id: String,
    /// The number that people know it by.
    number: Option<String>,
    /// When it was made, in seconds since 1970.
    created: Option<i64>,
    /// What is due, in the currency's smallest unit.
    amount_due: i64,
    currency: String,
    /// Where it can be read.
    pdf: Option<String>,
    description: Option<String>,
    /// The customer's own address.
    customer_email: Option<String>,
}

impl EmailedInvoice {
    /// What `invoice`, as Stripe answers it and as its events have it, says of the invoice `id`.
    pub(crate) fn of(id: &str, invoice: &Value) -> Self {
        let said = |name: &str| {
            let said = invoice[name].as_str().filter(|said| !said.is_empty());
            said.map(str::to_string)
        };
        Self {
            id: id.to_string(),
            number: said("number"),
            created: invoice["created"].as_i64().filter(|at| *at != 0),
            amount_due: invoice["amount_due"].as_i64().unwrap_or(0),
            currency: said("currency").unwrap_or_else(|| "usd".to_string()),
            pdf: said("invoice_pdf"),
            description: said("description"),
            customer_email: said("customer_email"),
        }
    }

    /// The email's subject, and what its template is filled with. With a project, and the address
    /// of this server, it links to the project's billing pages.
    fn email(
        &self,
        project_id: Option<Uuid>,
        dashboard_url: &str,
        now: DateTime<Utc>,
    ) -> (String, Map<String, Value>) {
        let number = self.number.as_deref().unwrap_or(&self.id);
        let made = self.created.and_then(|at| DateTime::from_timestamp(at, 0));
        let mut vars = Map::new();
        let mut say = |name: &str, value: String| vars.insert(name.to_string(), json!(value));
        say("invoiceNumber", number.to_string());
        say(
            "invoiceDate",
            made.unwrap_or(now).format("%b %d, %Y").to_string(),
        );
        let amount = amount_in_major_units(self.amount_due, &self.currency);
        let currency = self.currency.to_ascii_uppercase();
        say("amount", format!("{amount:.2} {currency}"));
        if let Some(description) = &self.description {
            say("description", description.clone());
        }
        if let Some(pdf) = &self.pdf {
            say("invoicePdfUrl", pdf.clone());
        }
        let server = dashboard_url.trim_end_matches('/');
        if let Some(project_id) = project_id.filter(|_| !server.is_empty()) {
            let settings = format!("{server}/dashboard/{project_id}/settings");
            say("dashboardLink", format!("{settings}/billing"));
            say("usageLink", format!("{settings}/usage-history"));
        }
        (format!("Invoice #{number} from OneUptime"), vars)
    }
}

/// Emails the projects' invoices.
#[derive(Debug, Clone)]
pub(super) struct InvoiceEmails {
    mailer: Arc<dyn BillingMailer>,
    dashboard_url: String,
}

impl InvoiceEmails {
    /// Emails them with `mailer`; their links lead to `dashboard_url`.
    pub(super) fn new(mailer: Arc<dyn BillingMailer>, dashboard_url: String) -> Self {
        Self {
            mailer,
            dashboard_url,
        }
    }

    /// Has `invoice` emailed once `write` is committed, to `recipients`, or to the customer's own
    /// address where the project names nobody. An error says that it does not come to that:
    /// `write` is to be rolled back then.
    pub(super) async fn owe(
        &self,
        write: &mut PgConnection,
        invoice: &EmailedInvoice,
        recipients: Vec<String>,
        project_id: Option<Uuid>,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        let recipients = if recipients.is_empty() {
            parse_email_list(invoice.customer_email.as_deref().unwrap_or_default())
        } else {
            recipients
        };
        let (subject, vars) = invoice.email(project_id, &self.dashboard_url, now);
        self.mailer
            .owe_template(
                write,
                &recipients,
                &subject,
                "Invoice.hbs",
                vars,
                project_id,
            )
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_invoice_is_emailed_with_what_stripe_says_of_it() {
        let project = Uuid::from_u128(7);
        let now = DateTime::from_timestamp(1_800_000_000, 0).unwrap_or_default();
        let said = EmailedInvoice::of(
            "in_7",
            &json!({
                "id": "in_7", "number": "ABCD-0007", "created": 1_790_000_000, "amount_due": 9950,
                "currency": "eur", "invoice_pdf": "https://stripe.test/in_7.pdf",
                "description": "Growth plan", "customer_email": "books@acme.test",
            }),
        );
        let (subject, vars) = said.email(Some(project), "https://cloud.test/", now);
        assert_eq!(subject, "Invoice #ABCD-0007 from OneUptime");
        let settings = format!("https://cloud.test/dashboard/{project}/settings");
        assert_eq!(
            Value::Object(vars),
            json!({
                "invoiceNumber": "ABCD-0007",
                "invoiceDate": "Sep 21, 2026",
                "amount": "99.50 EUR",
                "description": "Growth plan",
                "invoicePdfUrl": "https://stripe.test/in_7.pdf",
                "dashboardLink": format!("{settings}/billing"),
                "usageLink": format!("{settings}/usage-history"),
            })
        );

        // What Stripe does not say is left out, and there is no link without a project or an
        // address of this server.
        let little = EmailedInvoice::of("in_8", &json!({ "id": "in_8", "number": "" }));
        for (project, server) in [(None, "https://cloud.test"), (Some(project), "")] {
            let (subject, vars) = little.email(project, server, now);
            assert_eq!(subject, "Invoice #in_8 from OneUptime");
            assert_eq!(
                Value::Object(vars),
                json!({
                    "invoiceNumber": "in_8", "invoiceDate": "Jan 15, 2027", "amount": "0.00 USD",
                })
            );
        }
    }
}
