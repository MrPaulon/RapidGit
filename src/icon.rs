//! Icône de l'application, dessinée par le code : pas de fichier image à
//! décoder au démarrage. `examples/icone.rs` en tire le PNG des paquets.

/// Pixels RGBA d'une icône carrée de `size` pixels : carré arrondi orangé et
/// branche Git blanche (deux points reliés, un troisième qui bifurque).
pub fn rgba(size: u32) -> Vec<u8> {
    let s = size as f32;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    let bg = [0xf0, 0xa0, 0x4b];
    let fg = [0x23, 0x16, 0x0a];
    // Points et traits, en fractions de la taille.
    let dots = [(0.36, 0.26), (0.36, 0.74), (0.66, 0.40)];
    let dot_r = 0.085;
    let stroke = 0.045;
    let radius = 0.22;
    for y in 0..size {
        for x in 0..size {
            let (px, py) = ((x as f32 + 0.5) / s, (y as f32 + 0.5) / s);
            // Carré arrondi, avec un bord adouci d'un pixel.
            let qx = (px - 0.5).abs() - (0.5 - radius);
            let qy = (py - 0.5).abs() - (0.5 - radius);
            let outside = (qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0)) - radius;
            let alpha = (0.5 - outside * s).clamp(0.0, 1.0);
            // Distance aux éléments de la branche.
            let mut d = f32::MAX;
            for &(cx, cy) in &dots {
                d = d.min((px - cx).hypot(py - cy) - dot_r);
            }
            d = d.min(segment(px, py, dots[0], dots[1]) - stroke);
            d = d.min(curve(px, py, dots[2], dots[1]) - stroke);
            let ink = (0.5 - d * s).clamp(0.0, 1.0);
            for c in 0..3 {
                out.push((bg[c] as f32 * (1.0 - ink) + fg[c] as f32 * ink).round() as u8);
            }
            out.push((alpha * 255.0).round() as u8);
        }
    }
    out
}

fn segment(px: f32, py: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let t = (((px - a.0) * dx + (py - a.1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    (px - (a.0 + t * dx)).hypot(py - (a.1 + t * dy))
}

/// Courbe de la bifurcation, approchée par quelques segments.
fn curve(px: f32, py: f32, from: (f32, f32), to: (f32, f32)) -> f32 {
    let ctrl = (from.0, to.1 - 0.12);
    let point = |t: f32| {
        let u = 1.0 - t;
        (u * u * from.0 + 2.0 * u * t * ctrl.0 + t * t * to.0, u * u * from.1 + 2.0 * u * t * ctrl.1 + t * t * to.1)
    };
    (0..12).map(|i| segment(px, py, point(i as f32 / 12.0), point((i + 1) as f32 / 12.0))).fold(f32::MAX, f32::min)
}

/// PNG minimal (sans compression) : de quoi écrire l'icône sans dépendance.
pub fn png(size: u32) -> Vec<u8> {
    let pixels = rgba(size);
    let mut raw = Vec::with_capacity(pixels.len() + size as usize);
    for row in pixels.chunks(size as usize * 4) {
        raw.push(0); // aucun filtre
        raw.extend_from_slice(row);
    }
    // zlib avec des blocs « stockés » de 65 535 octets au plus.
    let mut z = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (i, block) in blocks.iter().enumerate() {
        z.push(u8::from(i + 1 == blocks.len()));
        let len = block.len() as u16;
        z.extend(len.to_le_bytes());
        z.extend((!len).to_le_bytes());
        z.extend_from_slice(block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in &raw {
        a = (a + byte as u32) % 65_521;
        b = (b + a) % 65_521;
    }
    z.extend(((b << 16) | a).to_be_bytes());

    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend(size.to_be_bytes());
    ihdr.extend(size.to_be_bytes());
    ihdr.extend([8, 6, 0, 0, 0]); // 8 bits, RGBA
    for (kind, data) in [(b"IHDR", ihdr), (b"IDAT", z), (b"IEND", Vec::new())] {
        out.extend((data.len() as u32).to_be_bytes());
        let mut chunk = kind.to_vec();
        chunk.extend(&data);
        out.extend(&chunk);
        out.extend(crc32(&chunk).to_be_bytes());
    }
    out
}

/// Fichier ICO (une image PNG par taille), que `build.rs` intègre à
/// l'exécutable Windows : c'est cette icône qu'affichent l'Explorateur, les
/// raccourcis et la barre des tâches.
pub fn ico(sizes: &[u32]) -> Vec<u8> {
    let images: Vec<Vec<u8>> = sizes.iter().map(|&s| png(s)).collect();
    let mut out = vec![0, 0, 1, 0];
    out.extend((sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (&size, image) in sizes.iter().zip(&images) {
        let side = if size >= 256 { 0 } else { size as u8 };
        out.extend([side, side, 0, 0]);
        out.extend(1u16.to_le_bytes()); // plans
        out.extend(32u16.to_le_bytes()); // bits par pixel
        out.extend((image.len() as u32).to_le_bytes());
        out.extend(offset.to_le_bytes());
        offset += image.len() as u32;
    }
    for image in images {
        out.extend(image);
    }
    out
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    #[test]
    fn crc_connu() {
        assert_eq!(super::crc32(b"IEND"), 0xae42_6082);
    }
}
