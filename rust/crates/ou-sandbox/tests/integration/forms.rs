//! The forms and the `params` that a script sends with `axios`. `axios_forms.json` holds what a
//! server receives from axios 1.20.0 for the same calls.

use async_trait::async_trait;
use ou_sandbox::{
    HttpBridge, HttpBridgeRequest, HttpBridgeResponse, SandboxError, SandboxOptions, SandboxRunner,
};
use parking_lot::Mutex;
use serde_json::json;
use std::sync::Arc;
use url::Url;

/// Keeps the requests, and answers each with nothing.
#[derive(Debug, Default)]
struct Kept(Mutex<Vec<HttpBridgeRequest>>);

#[async_trait]
impl HttpBridge for Kept {
    async fn execute(
        &self,
        request: HttpBridgeRequest,
    ) -> Result<HttpBridgeResponse, SandboxError> {
        self.0.lock().push(request);
        Ok(HttpBridgeResponse {
            status: 200,
            status_text: "OK".to_string(),
            headers: Vec::new(),
            body: Vec::new(),
            body_failure: None,
        })
    }
}

async fn sent_by(script: &str) -> (serde_json::Value, Vec<HttpBridgeRequest>) {
    let bridge = Arc::new(Kept::default());
    let options = SandboxOptions {
        script_timeout_ms: 20_000,
        http_bridge: Some(Arc::clone(&bridge) as Arc<dyn HttpBridge>),
        ..SandboxOptions::default()
    };
    let result = SandboxRunner::new().run_code(script, options).await;
    assert_eq!(result.script_error, None, "{result:?}");
    let sent = std::mem::take(&mut *bridge.0.lock());
    (result.return_value.into(), sent)
}

/// The fields of an address or a form, which axios and `Url` do not escape in the same places.
fn fields_of(address: &Url) -> Vec<(String, String)> {
    address.query_pairs().into_owned().collect()
}

#[tokio::test]
async fn forms_and_params_arrive_as_axios_sends_them() -> Result<(), Box<dyn std::error::Error>> {
    // A call, and the address, the content type and the body that arrive.
    type Sent = (String, String, Option<String>, String);
    let calls: Vec<Sent> = serde_json::from_str(include_str!("../fixtures/axios_forms.json"))?;
    let script: String = calls
        .iter()
        .map(|(call, ..)| format!("await {call};\n"))
        .collect();
    let (_, sent) = sent_by(&format!("const url = 'http://example.com/';\n{script}")).await;
    assert_eq!(sent.len(), calls.len());
    let base = Url::parse("http://example.com/")?;
    for (request, (call, address, kind, body)) in sent.iter().zip(calls) {
        let content_type = request.headers.iter().find_map(|(name, value)| {
            name.eq_ignore_ascii_case("content-type")
                .then_some(value.as_str())
        });
        let boundary = content_type.and_then(|kind| kind.split_once("boundary="));
        let plain = |text: &str| match boundary {
            Some((_, boundary)) => text.replace(boundary, "BOUNDARY"),
            None => text.to_string(),
        };
        assert_eq!(content_type.map(plain), kind, "{call}");
        // Each byte as the character with its number.
        let bytes = request.body.iter().flatten();
        let text: String = bytes.map(|byte| char::from(*byte)).collect();
        assert_eq!(plain(&text), body, "{call}");
        assert_eq!(
            fields_of(&Url::parse(&request.url)?),
            fields_of(&base.join(&address)?),
            "{call}"
        );
    }
    Ok(())
}

/// The name of a list goes with each value in it, so a form can be far larger than its data.
#[tokio::test]
async fn a_multipart_form_of_more_than_ten_megabytes_is_not_sent() {
    let (answer, sent) = sent_by(
        "const form = { headers: { 'content-type': 'multipart/form-data' } };
         const list = count => ({ ['n'.repeat(1000)]: Array(count).fill(1) });
         const out = [];
         for (const count of [2000, 11000]) {
           try { await axios.post('http://example.com/', list(count), form); out.push('sent'); }
           catch (error) { out.push(error.message); }
         }
         return out;",
    )
    .await;
    let over = "The params and forms of a script's requests may hold 10 MB together. The name of a list or an object is sent again with each value in it.";
    assert_eq!(answer, json!(["sent", over]));
    assert_eq!(sent.len(), 1);
}
