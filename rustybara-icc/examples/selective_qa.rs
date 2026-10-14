//! Local diagnostic only: compare explicit BPC policies without changing defaults.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let a: Vec<_> = std::env::args_os().collect();
    if a.len() != 6 {
        return Err("usage: selective_qa INPUT OUTPUT SOURCE_ICC DEST_ICC BPC(on|off)".into());
    }
    let output = std::path::Path::new(&a[2]);
    if output.exists() {
        return Err("Output exists; never overwrite case evidence".into());
    }
    let bpc = match a[5].to_str() {
        Some("on") => true,
        Some("off") => false,
        _ => return Err("BPC must be on or off".into()),
    };
    let mut doc = lopdf::Document::load(&a[1])?;
    rustybara_icc::selective_rgb::convert_rgb_to_cmyk_with_bpc(
        &mut doc,
        &std::fs::read(&a[3])?,
        &std::fs::read(&a[4])?,
        None,
        bpc,
    )?;
    doc.save_to(
        &mut std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(output)?,
    )?;
    Ok(())
}
