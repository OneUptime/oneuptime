use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn collect_templates(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_templates(root, &path, out);
        } else if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if name.ends_with(".html.j2") {
                if let Ok(rel) = path.strip_prefix(root) {
                    let rel_str = rel.to_string_lossy().replace('\\', "/");
                    out.push((rel_str, path));
                }
            }
        }
    }
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let templates_root = manifest_dir.join("templates");
    println!("cargo:rerun-if-changed=templates");
    println!("cargo:rerun-if-changed=data/home-catalog.json.gz");

    let mut files = Vec::new();
    collect_templates(&templates_root, &templates_root, &mut files);
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut generated = String::new();
    generated.push_str("/// All compiled Minijinja templates embedded at build time.\n");
    generated.push_str("pub const EMBEDDED_TEMPLATES: &[(&str, &str)] = &[\n");
    for (rel, full) in &files {
        let full_str = full.to_string_lossy().replace('\\', "/");
        generated.push_str(&format!("    ({rel:?}, include_str!({full_str:?})),\n"));
    }
    generated.push_str("];\n");

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap_or_default());
    let out_file = out_dir.join("embedded_templates.rs");
    if let Err(err) = fs::write(&out_file, generated) {
        eprintln!("failed to write {}: {err}", out_file.display());
        std::process::exit(1);
    }
}
