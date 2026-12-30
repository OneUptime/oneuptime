//! While a server admin has a product switched off, nobody creates, changes or deletes what it
//! keeps (`BaseAnalyticsAPI.assertProductIsOn`, `ServerProductRoutes.refuseWhileOff`). Reading
//! goes on: the products that are on show records of the others.

use crate::scope::CallerContext;
use crate::telemetry_exception_ai::wire;
use crate::{current_request_id, AnalyticsApiState};
use axum::response::Response;
use ou_base_api::router::route_error_answer;
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use ou_db_pg::DbError;

impl AnalyticsApiState {
    /// Refuses to change what the products that are off by `products` keep.
    pub fn with_server_products(mut self, products: Option<ServerProducts>) -> Self {
        self.server_products = products;
        self
    }

    /// Whether these routes know which products are off.
    pub const fn knows_what_is_switched_off(&self) -> bool {
        self.server_products.is_some()
    }

    /// The refusal of `caller`'s create, change or delete of a record of `table_name`, while the
    /// product that it is of is off. What the server itself does goes on.
    pub(crate) async fn refusal_of_write(
        &self,
        caller: &CallerContext,
        table_name: &str,
    ) -> Option<Response> {
        if caller.is_root {
            return None;
        }
        let products = self.server_products.as_ref()?;
        answer_of(products.assert_record_table_is_on(table_name).await)
    }

    /// The refusal of a route that changes what `product` keeps, while it is off.
    pub(crate) async fn refusal_while_off(&self, product: ProductKey) -> Option<Response> {
        let products = self.server_products.as_ref()?;
        answer_of(products.assert_product_is_on(product).await)
    }
}

/// A refusal in the status and the words of every other record of a product that is off.
fn answer_of(is_on: Result<(), DbError>) -> Option<Response> {
    let refusal = is_on.err()?;
    let answer = route_error_answer(&refusal, current_request_id().as_deref());
    Some(wire(answer))
}
