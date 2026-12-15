use std::{env, fs, path::PathBuf};

include!("src/icon.rs");

/// Construit un fichier .ico (images BMP 32 bits) sans dépendance externe.
fn make_ico(sizes: &[u32]) -> Vec<u8> {
    let images: Vec<Vec<u8>> = sizes
        .iter()
        .map(|&n| {
            let rgba = icon_rgba(n);
            let mut img = Vec::new();
            for v in [40u32, n, n * 2] {
                img.extend_from_slice(&v.to_le_bytes());
            }
            img.extend_from_slice(&1u16.to_le_bytes());
            img.extend_from_slice(&32u16.to_le_bytes());
            img.extend_from_slice(&[0u8; 24]);
            for y in (0..n).rev() {
                for x in 0..n {
                    let i = ((y * n + x) * 4) as usize;
                    img.extend_from_slice(&[rgba[i + 2], rgba[i + 1], rgba[i], rgba[i + 3]]);
                }
            }
            // Masque AND vide (la transparence vient du canal alpha)
            img.resize(img.len() + ((n + 31) / 32 * 4 * n) as usize, 0);
            img
        })
        .collect();

    let mut ico = vec![0, 0, 1, 0];
    ico.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (&n, img) in sizes.iter().zip(&images) {
        let dim = if n >= 256 { 0 } else { n as u8 };
        ico.extend_from_slice(&[dim, dim, 0, 0, 1, 0, 32, 0]);
        ico.extend_from_slice(&(img.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += img.len() as u32;
    }
    for img in images {
        ico.extend(img);
    }
    ico
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/icon.rs");
    println!("cargo:rerun-if-changed=icon.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut icon = PathBuf::from("icon.ico");
    if !icon.exists() {
        icon = PathBuf::from(env::var("OUT_DIR").unwrap()).join("icon.ico");
        fs::write(&icon, make_ico(&[16, 24, 32, 48, 64, 256])).expect("écriture de icon.ico");
    }
    let mut res = winres::WindowsResource::new();
    res.set_icon(icon.to_str().expect("chemin d'icône invalide"));
    res.set("ProductName", "Skript QuickDrop");
    res.set("FileDescription", "Skript QuickDrop");
    if let Err(e) = res.compile() {
        println!("cargo:warning=Icône non intégrée : {e}");
    }
}
