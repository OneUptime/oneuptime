//! A stand-in for Stripe that keeps the invoices of one customer, `cus_acme`, as Stripe keeps them: a draft is
//! finalized or deleted, an open one is paid or voided, and what is asked twice under one key is
//! done once. The answers of a step can be lost, whether Stripe does it or not.

use chrono::Utc;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;

/// What Stripe is asked for a prepaid balance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Step {
    Make,
    AddItem,
    Finalize,
    Pay,
    Void,
    Delete,
    Look,
    List,
    ReadCards,
}

impl Step {
    fn of(method: &str, path: &str) -> Self {
        match (method, path.rsplit('/').next().unwrap_or_default()) {
            ("POST", "invoices") => Self::Make,
            ("POST", "invoiceitems") => Self::AddItem,
            ("POST", "finalize") => Self::Finalize,
            ("POST", "pay") => Self::Pay,
            ("POST", "void") => Self::Void,
            ("DELETE", _) => Self::Delete,
            ("GET", "invoices") => Self::List,
            _ if path.starts_with("/invoices/") => Self::Look,
            _ => Self::ReadCards,
        }
    }
}

/// How the answers of a step are lost.
#[derive(Debug, Clone)]
pub enum Lost {
    /// Stripe never gets what it was asked.
    NotDone,
    /// Stripe does it.
    Done,
    /// Stripe does it, and the connection stays open until there is a permit.
    DoneAndKept(Arc<Semaphore>),
}

/// How the customer pays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Pays {
    #[default]
    ByCard,
    /// Its card is declined.
    WithADeclinedCard,
    /// Its card is declined, and it pays on Stripe's own page before the invoice is taken back.
    OnStripesPage,
    /// With a debit, which is on its way for days.
    FromABankAccount,
}

#[derive(Debug)]
struct Invoice {
    id: String,
    customer: String,
    status: &'static str,
    /// The state of its payment, once there is one.
    payment: Option<&'static str>,
    /// Whether Stripe charges it on its own.
    is_charged_by_stripe: bool,
    metadata: Map<String, Value>,
    items: Vec<(String, i64)>,
    discount: i64,
    created: i64,
}

impl Invoice {
    fn total(&self) -> i64 {
        self.items.iter().map(|(_, amount)| amount).sum()
    }

    fn is_paid(&self) -> bool {
        self.status == "paid" || self.payment == Some("processing")
    }

    fn as_json(&self) -> Value {
        let lines = self.items.iter().map(|(id, amount)| {
            json!({ "id": format!("il_{id}"), "object": "line_item", "amount": amount, "invoice_item": id })
        });
        let discounts = Some(self.discount).filter(|discount| *discount > 0);
        json!({
            "id": self.id,
            "object": "invoice",
            "customer": self.customer,
            "customer_email": "owner@acme.test",
            "status": self.status,
            "auto_advance": self.is_charged_by_stripe,
            "currency": "usd",
            "amount_due": self.total(),
            "created": self.created,
            "metadata": self.metadata,
            "payment_intent": self.payment.map(|status| json!({ "object": "payment_intent", "status": status })),
            "lines": { "object": "list", "data": lines.collect::<Vec<_>>() },
            "total_discount_amounts": discounts.map(|amount| json!({ "amount": amount })).into_iter().collect::<Vec<_>>(),
        })
    }
}

#[derive(Debug, Default)]
struct Kept {
    invoices: Vec<Invoice>,
    /// The items of deleted drafts, which the customer's next invoice would have.
    items_left: Vec<String>,
    pays: Pays,
    lost: HashMap<Step, Lost>,
    asked: Vec<Step>,
    /// What was answered under each key.
    answered: HashMap<String, (u16, Value)>,
}

/// The stand-in.
#[derive(Debug, Clone, Default)]
pub struct StripeInvoices(Arc<Mutex<Kept>>);

impl StripeInvoices {
    /// Serves it on a port of its own and answers the address.
    pub async fn serve(&self) -> std::io::Result<String> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let stripe = self.clone();
        tokio::spawn(async move {
            while let Ok((connection, _)) = listener.accept().await {
                let stripe = stripe.clone();
                tokio::spawn(async move { stripe.answer(connection).await });
            }
        });
        Ok(format!("http://{address}"))
    }

    pub fn customer_pays(&self, pays: Pays) {
        self.0.lock().pays = pays;
    }

    /// Loses the answers of `step` from now on.
    pub fn loses(&self, step: Step, lost: Lost) {
        self.0.lock().lost.insert(step, lost);
    }

    /// Loses no answer any more.
    pub fn answers_again(&self) {
        self.0.lock().lost.clear();
    }

    /// Waits until it was asked for `step`, and has done it.
    pub async fn until_asked(&self, step: Step) -> Result<(), String> {
        for _ in 0..2000 {
            if self.asked().contains(&step) {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Err(format!("nobody asked for {step:?} in ten seconds"))
    }

    /// What it was asked since the last time this was read.
    pub fn take_asked(&self) -> Vec<Step> {
        std::mem::take(&mut self.0.lock().asked)
    }

    fn asked(&self) -> Vec<Step> {
        self.0.lock().asked.clone()
    }

    /// The cents that customers paid, those on their way included.
    pub fn taken(&self) -> i64 {
        let kept = self.0.lock();
        let paid = kept.invoices.iter().filter(|invoice| invoice.is_paid());
        paid.map(Invoice::total).sum()
    }

    /// The invoices that customers paid, those whose money is on its way included, in the order
    /// of their numbers.
    pub fn paid(&self) -> Vec<String> {
        let kept = self.0.lock();
        let paid = kept.invoices.iter().filter(|invoice| invoice.is_paid());
        let mut paid: Vec<String> = paid.map(|invoice| invoice.id.clone()).collect();
        paid.sort();
        paid
    }

    /// What somebody could still be charged for: invoices that are neither paid nor taken back,
    /// those that Stripe charges on its own, and items without an invoice.
    pub fn could_still_be_charged(&self) -> Vec<String> {
        let kept = self.0.lock();
        let open = kept.invoices.iter().filter(|invoice| {
            let is_done = invoice.is_paid() || invoice.status == "void";
            !is_done || invoice.is_charged_by_stripe
        });
        let open = open.map(|invoice| invoice.id.clone());
        open.chain(kept.items_left.iter().cloned()).collect()
    }

    /// The newest invoice, as Stripe's events have it.
    pub fn newest_invoice(&self) -> Value {
        let kept = self.0.lock();
        kept.invoices
            .last()
            .map(Invoice::as_json)
            .unwrap_or_default()
    }

    /// Changes the newest invoice behind the server's back.
    pub fn newest_has_a_discount_and_is_paid(&self) {
        if let Some(invoice) = self.0.lock().invoices.last_mut() {
            invoice.discount = 500;
            invoice.status = "paid";
        }
    }

    async fn answer(&self, mut connection: TcpStream) -> std::io::Result<()> {
        let Some(asked) = Asked::read(&mut connection).await? else {
            return Ok(());
        };
        let step = Step::of(&asked.method, &asked.path);
        let lost = self.0.lock().lost.get(&step).cloned();
        if matches!(lost, Some(Lost::NotDone)) {
            return Ok(());
        }
        let (status, body) = self.0.lock().does(&asked, step);
        if let Some(Lost::DoneAndKept(permits)) = &lost {
            let _permit = permits.acquire().await;
        }
        if lost.is_some() {
            return Ok(());
        }
        let body = body.to_string();
        let answer = format!(
            "HTTP/1.1 {status} Said\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        connection.write_all(answer.as_bytes()).await?;
        connection.shutdown().await
    }
}

impl Kept {
    fn does(&mut self, asked: &Asked, step: Step) -> (u16, Value) {
        let before = asked.key.as_ref().and_then(|key| self.answered.get(key));
        let answer = before.cloned();
        let answer = answer.unwrap_or_else(|| self.step(asked, step));
        if let Some(key) = &asked.key {
            self.answered.insert(key.clone(), answer.clone());
        }
        self.asked.push(step);
        answer
    }

    fn step(&mut self, asked: &Asked, step: Step) -> (u16, Value) {
        match step {
            Step::Make => return (200, self.make(asked)),
            Step::AddItem => return self.add_item(asked),
            Step::List if asked.said_of("customer") != "cus_acme" => {
                return refused(400, Some("resource_missing"), "No such customer")
            }
            Step::List => return (200, self.list(asked)),
            Step::ReadCards => return (200, cards(asked)),
            _ => {}
        }
        // Whose id is after `/invoices/` or `/invoiceitems/`.
        let id = asked.path.split('/').nth(2).unwrap_or_default();
        if asked.path.starts_with("/invoiceitems/") {
            for invoice in &mut self.invoices {
                invoice.items.retain(|(item, _)| item != id);
            }
            return (200, json!({ "id": id, "deleted": true }));
        }
        let pays = self.pays;
        let Some(at) = self.invoices.iter().position(|invoice| invoice.id == id) else {
            return refused(404, Some("resource_missing"), "No such invoice");
        };
        let invoice = &mut self.invoices[at];
        match (step, invoice.status) {
            (Step::Look, _) => {}
            (Step::Delete, "draft") => {
                let deleted = self.invoices.remove(at);
                let items = deleted.items.into_iter().map(|(item, _)| item);
                self.items_left.extend(items);
                return (200, json!({ "id": id, "deleted": true }));
            }
            (Step::Finalize, "draft") => {
                invoice.status = "open";
                invoice.payment = Some("requires_payment_method");
                invoice.is_charged_by_stripe = asked.is_charged_by_stripe();
            }
            (Step::Pay, "open") => match pays {
                Pays::ByCard => {
                    invoice.status = "paid";
                    invoice.payment = Some("succeeded");
                }
                Pays::FromABankAccount => invoice.payment = Some("processing"),
                Pays::WithADeclinedCard | Pays::OnStripesPage => {
                    return refused(402, Some("card_declined"), "Your card was declined.")
                }
            },
            (Step::Void, "open") if pays == Pays::OnStripesPage => {
                invoice.status = "paid";
                invoice.payment = Some("succeeded");
                return refused(400, None, "You can only void open invoices.");
            }
            (Step::Void, "open") if !invoice.is_paid() => invoice.status = "void",
            (_, status) => {
                return refused(400, None, &format!("This is not possible: it is {status}."))
            }
        }
        (200, invoice.as_json())
    }

    fn make(&mut self, asked: &Asked) -> Value {
        let metadata = asked.said.iter().filter_map(|(name, value)| {
            let name = name.strip_prefix("metadata[")?.strip_suffix(']')?;
            Some((name.to_string(), json!(value)))
        });
        let invoice = Invoice {
            id: format!("in_{}", self.answered.len() + 1),
            customer: asked.said_of("customer").to_string(),
            status: "draft",
            payment: None,
            is_charged_by_stripe: asked.is_charged_by_stripe(),
            metadata: metadata.collect(),
            items: Vec::new(),
            discount: 0,
            created: Utc::now().timestamp(),
        };
        let made = invoice.as_json();
        self.invoices.push(invoice);
        made
    }

    fn add_item(&mut self, asked: &Asked) -> (u16, Value) {
        let of = asked.said_of("invoice");
        let id = format!("ii_{}", self.answered.len() + 1);
        let amount = asked.said_of("amount").parse().unwrap_or_default();
        let mut drafts = self.invoices.iter_mut().filter(|i| i.status == "draft");
        match drafts.find(|invoice| invoice.id == of) {
            Some(invoice) => invoice.items.push((id.clone(), amount)),
            None => return refused(400, None, "This invoice is not a draft."),
        }
        (
            200,
            json!({ "id": id, "object": "invoiceitem", "amount": amount }),
        )
    }

    fn list(&self, asked: &Asked) -> Value {
        let at = |name: &str| asked.said_of(name).parse::<i64>().unwrap_or_default();
        let around = at("created[gte]")..=at("created[lte]");
        let newest_first = self.invoices.iter().rev();
        let found = newest_first.filter(|invoice| around.contains(&invoice.created));
        let found: Vec<Value> = found.map(Invoice::as_json).collect();
        json!({ "object": "list", "data": found, "has_more": false })
    }
}

/// The customer's one card.
fn cards(asked: &Asked) -> Value {
    if asked.path == "/payment_methods" {
        let is_card = asked.said_of("type") == "card";
        let card = json!({ "id": "pm_1", "card": { "brand": "visa", "last4": "4242" } });
        let held = is_card.then_some(card);
        return json!({ "object": "list", "data": held.into_iter().collect::<Vec<_>>(), "has_more": false });
    }
    json!({
        "id": "cus_acme",
        "invoice_settings": { "default_payment_method": "pm_1" },
        "metadata": { "send_invoices_by_email": "true" },
    })
}

fn refused(status: u16, code: Option<&str>, message: &str) -> (u16, Value) {
    let kind = if status == 402 {
        "card_error"
    } else {
        "invalid_request_error"
    };
    let error = json!({ "type": kind, "code": code, "message": message });
    (status, json!({ "error": error }))
}

/// A request that Stripe was sent.
#[derive(Debug)]
struct Asked {
    method: String,
    path: String,
    /// Its query and its form.
    said: Vec<(String, String)>,
    key: Option<String>,
}

impl Asked {
    /// Reads it; none when the connection ends before it does.
    async fn read(connection: &mut TcpStream) -> std::io::Result<Option<Self>> {
        let mut read = Vec::new();
        let head_ends = loop {
            if let Some(end) = read.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                break end + 4;
            }
            if connection.read_buf(&mut read).await? == 0 {
                return Ok(None);
            }
        };
        let head = String::from_utf8_lossy(&read[..head_ends]).into_owned();
        let header = |name: &str| {
            let mut headers = head.lines().skip(1).filter_map(|line| line.split_once(':'));
            headers
                .find(|(header, _)| header.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.trim().to_string())
        };
        let length = header("content-length").and_then(|length| length.parse::<usize>().ok());
        while read.len() < head_ends + length.unwrap_or_default() {
            if connection.read_buf(&mut read).await? == 0 {
                return Ok(None);
            }
        }
        let mut asked = head.split_whitespace();
        let method = asked.next().unwrap_or_default().to_string();
        let target = asked.next().unwrap_or_default();
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let said = url::form_urlencoded::parse(query.as_bytes())
            .chain(url::form_urlencoded::parse(&read[head_ends..]))
            .map(|(name, value)| (name.into_owned(), value.into_owned()));
        Ok(Some(Self {
            method,
            path: path.to_string(),
            said: said.collect(),
            key: header("idempotency-key"),
        }))
    }

    fn said_of(&self, name: &str) -> &str {
        let said = self.said.iter().find(|(said, _)| said == name);
        said.map(|(_, value)| value.as_str()).unwrap_or_default()
    }

    /// Stripe charges an invoice on its own unless it is told not to.
    fn is_charged_by_stripe(&self) -> bool {
        self.said_of("auto_advance") != "false"
    }
}
