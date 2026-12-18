// Cargo runs and tests must work before Meson installs the schema.
fn main() -> std::io::Result<()> {
    println!("cargo:rerun-if-changed=data/org.example.RustGram.gschema.xml");
    let out = std::env::var_os("OUT_DIR")
        .ok_or_else(|| std::io::Error::other("Missing Cargo OUT_DIR"))?;
    let status = std::process::Command::new("glib-compile-schemas")
        .args(["--strict", "--targetdir"])
        .arg(out)
        .arg("data")
        .status()?;
    if !status.success() {
        return Err(std::io::Error::other("GSettings schema compilation failed"));
    }
    Ok(())
}
