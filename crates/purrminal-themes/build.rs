//! Embeds every file in `schemes/` (ported verbatim from Tabby's
//! `tabby-community-color-schemes/schemes`) into the binary.
use std::{env, fs, path::Path};

fn main() {
    // Cargo may reuse this executable across temporary paths to the checkout.
    let manifest = env::var_os("CARGO_MANIFEST_DIR").expect("manifest directory");
    let dir = Path::new(&manifest)
        .join("schemes")
        .canonicalize()
        .expect("schemes directory");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut names: Vec<String> = fs::read_dir(&dir)
        .expect("schemes dir")
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    let mut out = String::from("pub(crate) static EMBEDDED: &[(&str, &str)] = &[\n");
    for n in &names {
        let path = dir.join(n);
        out.push_str(&format!(
            "    ({:?}, include_str!({:?})),\n",
            n,
            path.display().to_string()
        ));
    }
    out.push_str("];\n");
    let dest = Path::new(&env::var("OUT_DIR").unwrap()).join("embedded_schemes.rs");
    fs::write(dest, out).unwrap();
}
