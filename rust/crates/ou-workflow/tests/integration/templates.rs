//! The workflow templates the Dashboard ships, as
//! `Scripts/RustCodegen/GenerateWorkflowTemplateGraphs.js` writes them down.

use std::io::Read as _;

use flate2::read::GzDecoder;
use serde_json::Value;

const TEMPLATES: &[u8] = include_bytes!("../fixtures/workflow_templates.json.gz");

/// Every template: its `id`, what it asks for (`variables`), and its `graph` as it is saved.
pub fn shipped_templates() -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    let mut json = String::new();
    GzDecoder::new(TEMPLATES).read_to_string(&mut json)?;
    Ok(serde_json::from_str(&json)?)
}

pub fn shipped_template(id: &str) -> Result<Value, Box<dyn std::error::Error>> {
    shipped_templates()?
        .into_iter()
        .find(|template| template["id"] == id)
        .ok_or_else(|| format!("no template {id}").into())
}
