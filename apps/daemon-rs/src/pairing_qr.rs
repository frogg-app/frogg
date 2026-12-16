//! Pairing QR rendering, ported from `server/pairing-qr.ts` (node-qrcode's `svg` and
//! `utf8` renderers). Error correction M without boosting, as node-qrcode's default.
//! The renderers match node-qrcode byte for byte; the segmentation does not (node-qrcode
//! mixes modes optimally, this picks one), so a long URL can encode to a different but
//! equally valid symbol.

use qrcodegen::{QrCode, QrCodeEcc, QrSegment};

fn encode(url: &str) -> Option<QrCode> {
    let segments = QrSegment::make_segments(url);
    QrCode::encode_segments_advanced(
        &segments,
        QrCodeEcc::Medium,
        qrcodegen::Version::MIN,
        qrcodegen::Version::MAX,
        None,
        false,
    )
    .ok()
}

fn modules(qr: &QrCode) -> (usize, Vec<bool>) {
    let size = qr.size() as usize;
    let mut data = Vec::with_capacity(size * size);
    for y in 0..size as i32 {
        for x in 0..size as i32 {
            data.push(qr.get_module(x, y));
        }
    }
    (size, data)
}

/// `renderPairingQrSvg`: `QRCode.toString(url, { type: "svg", margin: 1 })`.
pub fn svg(url: &str) -> Option<String> {
    let qr = encode(url)?;
    let (size, data) = modules(&qr);
    let margin = 1;
    let total = size + margin * 2;
    // `qrToPath` in node-qrcode's svg-tag renderer: one horizontal run per stroke.
    let mut path = String::new();
    let mut move_by = 0;
    let mut new_row = false;
    let mut line = 0;
    for (i, &dark) in data.iter().enumerate() {
        let col = i % size;
        let row = i / size;
        if col == 0 && !new_row {
            new_row = true;
        }
        if dark {
            line += 1;
            if !(i > 0 && col > 0 && data[i - 1]) {
                if new_row {
                    path.push_str(&format!("M{} {}", col + margin, row + margin));
                    path.push_str(".5");
                } else {
                    path.push_str(&format!("m{move_by} 0"));
                }
                move_by = 0;
                new_row = false;
            }
            if !(col + 1 < size && data[i + 1]) {
                path.push_str(&format!("h{line}"));
                line = 0;
            }
        } else {
            move_by += 1;
        }
    }
    Some(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {total} {total}\" shape-rendering=\"crispEdges\"><path fill=\"#ffffff\" d=\"M0 0h{total}v{total}H0z\"/><path stroke=\"#000000\" d=\"{path}\"/></svg>\n"
    ))
}

const BLACK_ON_WHITE: &str = "\u{1b}[47m\u{1b}[30m";
const RESET_COLORS: &str = "\u{1b}[0m";

/// `renderPairingQr`: node-qrcode's `utf8` renderer with margin 4, each line wrapped
/// in black-on-white.
pub fn terminal(url: &str) -> Option<String> {
    let qr = encode(url)?;
    let (size, data) = modules(&qr);
    let margin = 4;
    let block = |top: bool, bottom: bool| match (top, bottom) {
        (true, true) => '█',
        (true, false) => '▀',
        (false, true) => '▄',
        (false, false) => ' ',
    };
    let blank_line = " ".repeat(size + margin * 2);
    let side = " ".repeat(margin);
    let mut lines: Vec<String> = Vec::new();
    for _ in 0..margin / 2 {
        lines.push(blank_line.clone());
    }
    let mut i = 0;
    while i < size {
        let mut line = side.clone();
        for j in 0..size {
            let top = data[i * size + j];
            let bottom = data.get((i + 1) * size + j).copied().unwrap_or(false);
            line.push(block(top, bottom));
        }
        line.push_str(&side);
        lines.push(line);
        i += 2;
    }
    for _ in 0..margin / 2 {
        lines.push(blank_line.clone());
    }
    Some(
        lines
            .iter()
            .map(|line| format!("{BLACK_ON_WHITE}{line}{RESET_COLORS}"))
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svg_matches_the_node_renderer_shape() {
        let out = svg("https://app.example.test/#offer=abc").unwrap();
        assert!(out.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 "));
        assert!(out.contains("<path fill=\"#ffffff\" d=\"M0 0h"));
        assert!(out.contains("<path stroke=\"#000000\" d=\"M1 1.5h7"));
        assert!(out.ends_with("</svg>\n"));
    }

    #[test]
    fn terminal_lines_are_wrapped_and_square() {
        let out = terminal("frogg").unwrap();
        let lines: Vec<&str> = out.split('\n').collect();
        assert!(lines
            .iter()
            .all(|l| l.starts_with(BLACK_ON_WHITE) && l.ends_with(RESET_COLORS)));
        // Version 1 (21 modules) plus 4 margin each side; two rows per line.
        let width = lines[0].len() - BLACK_ON_WHITE.len() - RESET_COLORS.len();
        assert_eq!(width, 29);
        assert_eq!(lines.len(), 2 + 11 + 2);
    }
}
