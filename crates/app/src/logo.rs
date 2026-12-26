// The logo's three strokes on a teal tile, drawn so there is no image file to
// keep in step. Also included by build.rs, for the icon of the exe file.

/// Straight-alpha RGBA, `size` by `size`.
pub fn rgba(size: u32) -> Vec<u8> {
    // Laid out on a 64-point tile. `soft` is one pixel in those points.
    let soft = 64.0 / size as f32;
    let cover = |distance: f32| (distance / soft + 0.5).clamp(0.0, 1.0);
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let (x, y) = ((x as f32 + 0.5) * soft, (y as f32 + 0.5) * soft);
            let corner = |v: f32| ((v - 32.0).abs() - 18.0).max(0.0);
            let inside = cover(14.0 - corner(x).hypot(corner(y)));
            let slant = x + (y - 32.0) * 0.45;
            let stroke = [(13.0, 27.0, 50.0), (26.5, 20.0, 45.0), (40.0, 14.0, 39.0)]
                .into_iter()
                .map(|(left, top, bottom)| {
                    let across = 5.0 - (slant - left - 5.0_f32).abs();
                    let along = (y - top).min(bottom - y);
                    cover(across.min(along))
                })
                .fold(0.0, f32::max);
            for tile in [5.0, 80.0, 109.0] {
                rgba.push((tile + (255.0 - tile) * stroke) as u8);
            }
            rgba.push((inside * 255.0) as u8);
        }
    }
    rgba
}
