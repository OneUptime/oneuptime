//! The webhooks of the providers of calls and SMS, posted to an app of these tests.

use axum::Router;
pub use ou_notifications::provider_webhooks::{
    posts_forms, telnyx_public_key, vonage_authorization, Webhook, PUBLIC_BASE,
};

use crate::router_support::{send, BoxError, Reply};

pub trait PostTo {
    async fn post_to(&self, app: &Router) -> Result<Reply, BoxError>;
}

impl PostTo for Webhook {
    async fn post_to(&self, app: &Router) -> Result<Reply, BoxError> {
        send(app, self.request()?).await
    }
}
