use flate2::{write::GzEncoder, Compression};
use std::{env, fs::File, io, path::PathBuf};

fn main() -> io::Result<()> {
    const CATALOG: &str = "src/canonical/data/canonical_models.json";
    println!("cargo:rerun-if-changed={CATALOG}");
    let destination = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo supplies OUT_DIR"))
        .join("canonical_models.json.gz");
    let mut compressed = GzEncoder::new(File::create(destination)?, Compression::default());
    io::copy(&mut File::open(CATALOG)?, &mut compressed)?;
    compressed.finish()?;
    Ok(())
}
