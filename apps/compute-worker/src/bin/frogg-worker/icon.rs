//! The icon by the clock, on Windows and Linux.
use crate::app::Look;
use std::io;

/// Frogg's logo, with a dot for what the worker is doing, as RGBA with its width and height. Grey when it can't take work.
pub fn rgba(look: Look) -> (Vec<u8>, u32, u32) {
    let decoder = png::Decoder::new(io::Cursor::new(include_bytes!(
        "../../../assets/logo-32.png"
    )));
    let mut reader = decoder.read_info().expect("valid logo");
    let mut px = vec![0; reader.output_buffer_size().expect("small logo")];
    let size = reader.next_frame(&mut px).expect("valid logo");
    let dot = match look {
        Look::Off => None,
        Look::Ready => None,
        Look::Attention => Some([229, 178, 84]),
        Look::Working => Some([111, 207, 135]),
    };
    for (i, p) in px.chunks_exact_mut(4).enumerate() {
        if look == Look::Off {
            let grey = (u32::from(p[0]) * 3 + u32::from(p[1]) * 6 + u32::from(p[2])) / 10;
            p[..3].fill((grey / 2 + 85) as u8);
        }
        let Some(colour) = dot else { continue };
        let (x, y) = (
            (i as u32 % size.width) as f32,
            (i as u32 / size.width) as f32,
        );
        let away = ((x - 24.5).powi(2) + (y - 7.0).powi(2)).sqrt();
        if away < 8.5 {
            // A clear ring keeps the dot apart from the logo. The frog has the corner below.
            p[3] = ((8.5 - away)
                .min(1.0)
                .mul_add(-f32::from(p[3]), f32::from(p[3]))) as u8;
        }
        if away < 6.5 {
            p[..3].copy_from_slice(&colour);
            p[3] = ((6.5 - away).min(1.0) * 255.0) as u8;
        }
    }
    (px, size.width, size.height)
}
