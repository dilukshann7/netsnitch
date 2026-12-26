//! Gives netsnitch.exe its icon and name in Explorer and Task Manager.

#[path = "src/logo.rs"]
mod logo;

fn main() {
    println!("cargo::rerun-if-changed=src/logo.rs");
    let icon = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("netsnitch.ico");
    std::fs::write(&icon, ico(&[16, 20, 24, 32, 48, 64, 256])).unwrap();
    winresource::WindowsResource::new()
        .set_icon(icon.to_str().unwrap())
        .set("FileDescription", "NetSnitch")
        .set("ProductName", "NetSnitch")
        .compile()
        .unwrap();
}

/// An icon file is a directory of images, which may be PNGs.
fn ico(sizes: &[u32]) -> Vec<u8> {
    let images: Vec<Vec<u8>> = sizes.iter().map(|&size| png(size)).collect();
    let mut file = vec![0, 0, 1, 0, sizes.len() as u8, 0];
    let mut offset = 6 + 16 * sizes.len();
    for (&size, image) in sizes.iter().zip(&images) {
        // 256 does not fit and is written as 0.
        file.extend([size as u8, size as u8, 0, 0, 1, 0, 32, 0]);
        file.extend((image.len() as u32).to_le_bytes());
        file.extend((offset as u32).to_le_bytes());
        offset += image.len();
    }
    file.extend(images.concat());
    file
}

fn png(size: u32) -> Vec<u8> {
    let mut data = Vec::new();
    let mut encoder = png::Encoder::new(&mut data, size, size);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&logo::rgba(size)).unwrap();
    writer.finish().unwrap();
    data
}
