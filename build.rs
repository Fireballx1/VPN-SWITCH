use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn write_icon(path: &PathBuf) {
    // 32x32 ICO：橙色圆盘，与托盘图标一致。构建时生成，仓库里不存二进制文件。
    let size: i32 = 32;
    let mut bmp: Vec<u8> = Vec::new();
    for y in (0..size).rev() {
        for x in 0..size {
            let (dx, dy) = (x - 15, y - 15);
            let d = dx * dx + dy * dy;
            let px: [u8; 4] = if d <= 196 {
                if d > 36 { [0, 81, 255, 255] } else { [255, 255, 255, 255] }
            } else {
                [0, 0, 0, 0]
            };
            bmp.extend_from_slice(&px);
        }
    }
    let mask = vec![0u8; (size as usize / 8) * size as usize];
    let mut dib: Vec<u8> = Vec::new();
    dib.extend_from_slice(&40u32.to_le_bytes());
    dib.extend_from_slice(&size.to_le_bytes());
    dib.extend_from_slice(&(size * 2).to_le_bytes());
    dib.extend_from_slice(&1u16.to_le_bytes());
    dib.extend_from_slice(&32u16.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&((bmp.len() + mask.len()) as u32).to_le_bytes());
    dib.extend_from_slice(&[0u8; 16]);
    dib.extend_from_slice(&bmp);
    dib.extend_from_slice(&mask);
    let mut ico: Vec<u8> = Vec::new();
    ico.extend_from_slice(&[0, 0, 1, 0, 1, 0]);
    ico.extend_from_slice(&[size as u8, size as u8, 0, 0]);
    ico.extend_from_slice(&1u16.to_le_bytes());
    ico.extend_from_slice(&32u16.to_le_bytes());
    ico.extend_from_slice(&(dib.len() as u32).to_le_bytes());
    ico.extend_from_slice(&22u32.to_le_bytes());
    ico.extend_from_slice(&dib);
    fs::write(path, ico).expect("write icon");
}

fn main() {
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=app.manifest");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    write_icon(&out.join("app.ico"));
    let res = out.join("app.res");
    let windres = env::var("WINDRES").unwrap_or_else(|_| "x86_64-w64-mingw32-windres".into());
    let status = Command::new(&windres)
        .arg(format!("--include-dir={}", out.display()))
        .args(["app.rc", "-O", "coff", "-o"])
        .arg(&res)
        .status()
        .expect("failed to run windres");
    assert!(status.success(), "windres failed");
    println!("cargo:rustc-link-arg={}", res.display());
}
