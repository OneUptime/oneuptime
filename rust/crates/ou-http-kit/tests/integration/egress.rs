//! Which addresses `ou_http_kit::egress::check_address` lets no request reach, which it lets
//! one reach only while private networks are allowed, and what each refusal says. The MCP
//! proxy, SMTP sends and the code hosts all decide with it.
//!
//! fixtures/egress_targets.json has the addresses. The other guards are held to the same list:
//! `ou_http_kit::classify_ip` (in lib.rs), the words of ou-probe's refusals, and the browser
//! runner's guard, which is TypeScript (packages/BrowserRunner/Tests/Utils/EgressGuard.test.ts).

use ou_http_kit::egress::check_address;
use ou_http_kit::testing::TestError;
use serde_json::Value;

#[test]
fn an_address_is_judged_as_every_guard_judges_it() -> Result<(), TestError> {
    let targets: Value = serde_json::from_str(include_str!("../fixtures/egress_targets.json"))?;
    for target in targets["addresses"].as_array().ok_or("no addresses")? {
        let address = target["address"].as_str().ok_or("no address")?;
        let (always, private) = (target["tier"] == "forbidden", target["tier"] == "private");
        for block_private in [true, false] {
            let verdict = check_address(address.parse()?, block_private)
                .map(|blocked| (blocked.reason, blocked.is_private_network));
            let expected = (always || private && block_private)
                .then(|| target["reason"].as_str().map(|reason| (reason, private)))
                .flatten();
            assert_eq!(verdict, expected, "{address} {block_private}");
        }
    }
    Ok(())
}
