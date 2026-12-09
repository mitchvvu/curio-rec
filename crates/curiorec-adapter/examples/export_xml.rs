//! Export one recording as Final Cut Pro 7 XML and as a FilmCraft project.
//!
//! ```text
//! cargo run --example export_xml -p curiorec-adapter -- <recording dir>
//! ```
//!
//! The XML goes to `<recording dir>/exports/CurioRec-<id>.xml`. Open it in Premiere Pro with
//! File ▸ Import to check the Motion keyframes and the audio tracks.

use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .ok_or("usage: export_xml <recording dir>")?;
    let meta = curiorec_capture::read_meta(&dir)?;
    let exported = curiorec_adapter::export_fcp7(&meta, &dir)?;
    let exports = dir.join("exports");
    std::fs::create_dir_all(&exports)?;
    let xml = exports.join(format!("CurioRec-{}.xml", meta.id));
    std::fs::write(&xml, &exported.bytes)?;
    let project = exports.join(format!("CurioRec-{}.fcproj", meta.id));
    std::fs::write(
        &project,
        filmcraft_format::encode(&curiorec_adapter::build_project(&meta, &dir)?, true),
    )?;

    println!("wrote {} ({} bytes)", xml.display(), exported.bytes.len());
    println!("wrote {}", project.display());
    for warning in &exported.warnings {
        println!("note: {warning}");
    }
    Ok(())
}
