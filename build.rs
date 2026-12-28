//! Embeds every file of `ui/` in the binary.
use std::fmt::Write;

fn main() {
    println!("cargo:rerun-if-changed=ui");
    let dir = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("ui");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .map(|d| d.flatten().map(|e| e.path()).filter(|p| p.is_file()).collect())
        .unwrap_or_default();
    files.sort();
    let mut out = String::from("pub static UI: &[(&str, &[u8])] = &[\n");
    for f in &files {
        println!("cargo:rerun-if-changed={}", f.display());
        let name = f.file_name().unwrap().to_string_lossy();
        writeln!(out, "    ({name:?}, include_bytes!({:?})),", f.display().to_string()).unwrap();
    }
    out.push_str("];\n");
    let to = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("ui.rs");
    std::fs::write(to, out).unwrap();
}
