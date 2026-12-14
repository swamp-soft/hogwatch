/// One rasterizer for the Windows resource and the themed window icon.
pub fn pixels([cpu, ram, gpu]: [[u8; 3]; 3]) -> Vec<u8> {
    let n = 64usize;
    let mut rgba = vec![0u8; n * n * 4];
    let bars = [(14.0, 30.0, cpu), (28.0, 44.0, ram), (42.0, 22.0, gpu)];
    for y in 0..n {
        for x in 0..n {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let r = 14.0;
            let cx = fx.clamp(r, n as f32 - r);
            let cy = fy.clamp(r, n as f32 - r);
            let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
            let a = (r + 0.5 - d).clamp(0.0, 1.0);
            if a == 0.0 {
                continue;
            }
            let mut c = [0x17u8, 0x1B, 0x22];
            for &(bx, h, col) in &bars {
                if fx >= bx && fx < bx + 9.0 && fy >= 52.0 - h && fy < 52.0 {
                    c = col;
                }
            }
            let i = (y * n + x) * 4;
            rgba[i..i + 4].copy_from_slice(&[c[0], c[1], c[2], (a * 255.0) as u8]);
        }
    }
    rgba
}
