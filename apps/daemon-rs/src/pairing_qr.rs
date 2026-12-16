//! Pairing QR rendering, ported from `server/pairing-qr.ts` (node-qrcode's `svg` and
//! `utf8` renderers). Error correction M without boosting, as node-qrcode's default.
//! The symbol matches node-qrcode module for module: its segmentation (the shortest
//! path over numeric / alphanumeric / byte runs, quirks included), its version choice
//! and its mask penalty are ported here; qrcodegen does the encoding.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

use qrcodegen::{Mask, QrCode, QrCodeEcc, QrSegment, Version};

/// Data codewords at error correction M, versions 1..=40 (node-qrcode's tables).
const DATA_CODEWORDS_M: [u32; 40] = [
    16, 28, 44, 64, 86, 108, 124, 154, 182, 216, 254, 290, 334, 365, 415, 453, 507, 563, 627, 669,
    714, 782, 860, 914, 1000, 1062, 1128, 1193, 1267, 1373, 1455, 1541, 1631, 1725, 1812, 1914,
    1992, 2102, 2216, 2334,
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Numeric,
    Alphanumeric,
    Byte,
}

impl Mode {
    fn of(c: char) -> Self {
        match c {
            '0'..='9' => Mode::Numeric,
            'A'..='Z' | ' ' | '$' | '%' | '*' | '+' | '-' | '.' | '/' | ':' => Mode::Alphanumeric,
            _ => Mode::Byte,
        }
    }

    /// `Mode.getCharCountIndicator`.
    fn cci(self, version: u32) -> u32 {
        let bits = match self {
            Mode::Numeric => [10, 12, 14],
            Mode::Alphanumeric => [9, 11, 13],
            Mode::Byte => [8, 16, 16],
        };
        bits[if version < 10 {
            0
        } else if version < 27 {
            1
        } else {
            2
        }]
    }

    /// `getSegmentBitsLength`.
    fn bits(self, length: u32) -> u32 {
        match self {
            Mode::Numeric => {
                10 * (length / 3)
                    + match length % 3 {
                        0 => 0,
                        r => r * 3 + 1,
                    }
            }
            Mode::Alphanumeric => 11 * (length / 2) + 6 * (length % 2),
            Mode::Byte => 8 * length,
        }
    }
}

#[derive(Clone, Debug)]
struct Seg {
    mode: Mode,
    data: String,
    /// Characters, or UTF-8 bytes in byte mode.
    length: u32,
}

impl Seg {
    fn new(mode: Mode, data: String) -> Self {
        let length = match mode {
            Mode::Byte => data.len(),
            _ => data.chars().count(),
        } as u32;
        Self { mode, data, length }
    }
}

/// `getSegmentsFromString` (Kanji off): maximal runs of each class, in order.
fn raw_split(data: &str) -> Vec<Seg> {
    let mut out: Vec<Seg> = Vec::new();
    let mut run = String::new();
    let mut mode = None;
    for c in data.chars() {
        let m = Mode::of(c);
        if mode.is_some_and(|prev| prev != m) {
            out.push(Seg::new(mode.unwrap(), std::mem::take(&mut run)));
        }
        mode = Some(m);
        run.push(c);
    }
    if let Some(m) = mode {
        out.push(Seg::new(m, run));
    }
    out
}

/// `Version.getBestVersionForData` at error correction M.
fn best_version(segs: &[Seg]) -> Option<u32> {
    let capacity = |v: u32| DATA_CODEWORDS_M[v as usize - 1] * 8;
    match segs {
        [] => Some(1),
        [seg] => (1..=40).find(|&v| {
            let usable = capacity(v) as f64 - (seg.mode.cci(v) + 4) as f64;
            let max = match seg.mode {
                Mode::Numeric => (usable / 10.0 * 3.0).floor(),
                Mode::Alphanumeric => (usable / 11.0 * 2.0).floor(),
                Mode::Byte => (usable / 8.0).floor(),
            };
            seg.length as f64 <= max
        }),
        _ => (1..=40).find(|&v| {
            let total: u32 = segs
                .iter()
                .map(|s| s.mode.cci(v) + 4 + s.mode.bits(s.length))
                .sum();
            total <= capacity(v)
        }),
    }
}

/// `Segments.fromString`: node-qrcode's graph (with its `lastCount` bookkeeping exactly as
/// written) and dijkstrajs's search, ties broken in push order.
fn optimize(data: &str, version: u32) -> Vec<Seg> {
    let groups: Vec<Vec<Seg>> = raw_split(data)
        .into_iter()
        .map(|seg| {
            let alt = |mode| Seg::new(mode, seg.data.clone());
            match seg.mode {
                Mode::Numeric => vec![alt(Mode::Numeric), alt(Mode::Alphanumeric), alt(Mode::Byte)],
                Mode::Alphanumeric => vec![alt(Mode::Alphanumeric), alt(Mode::Byte)],
                Mode::Byte => vec![seg],
            }
        })
        .collect();
    // Node ids: 0 = start, then one per (group, alternative), then end.
    let mut ids: Vec<(usize, usize)> = Vec::new();
    let mut index: HashMap<(usize, usize), usize> = HashMap::new();
    for (i, group) in groups.iter().enumerate() {
        for j in 0..group.len() {
            index.insert((i, j), ids.len() + 1);
            ids.push((i, j));
        }
    }
    let end = ids.len() + 1;
    let mut edges: Vec<Vec<(usize, u32)>> = vec![Vec::new(); end + 1];
    let mut last_count: Vec<u32> = vec![0; end + 1];
    let mut prev: Vec<usize> = vec![0];
    for (i, group) in groups.iter().enumerate() {
        let mut current = Vec::new();
        for (j, node) in group.iter().enumerate() {
            let key = index[&(i, j)];
            current.push(key);
            for &p in &prev {
                let prev_mode = (p != 0).then(|| {
                    let (pi, pj) = ids[p - 1];
                    groups[pi][pj].mode
                });
                let cost = if prev_mode == Some(node.mode) {
                    let cost =
                        node.mode.bits(last_count[p] + node.length) - node.mode.bits(last_count[p]);
                    last_count[p] += node.length;
                    cost
                } else {
                    if p != 0 {
                        last_count[p] = node.length;
                    }
                    node.mode.bits(node.length) + 4 + node.mode.cci(version)
                };
                edges[p].push((key, cost));
            }
        }
        prev = current;
    }
    for &p in &prev {
        edges[p].push((end, 0));
    }

    let mut costs: Vec<Option<u64>> = vec![None; end + 1];
    let mut pred: Vec<Option<usize>> = vec![None; end + 1];
    costs[0] = Some(0);
    let mut seq = 0u64;
    let mut open = BinaryHeap::new();
    open.push(Reverse((0u64, seq, 0usize)));
    while let Some(Reverse((cost_u, _, u))) = open.pop() {
        for &(v, edge) in &edges[u] {
            let through = cost_u + edge as u64;
            if costs[v].is_none_or(|c| c > through) {
                costs[v] = Some(through);
                seq += 1;
                open.push(Reverse((through, seq, v)));
                pred[v] = Some(u);
            }
        }
    }
    let mut path = Vec::new();
    let mut u = pred[end];
    while let Some(node) = u.filter(|&n| n != 0) {
        path.push(node);
        u = pred[node];
    }
    path.reverse();

    // `mergeSegments`.
    let mut merged: Vec<Seg> = Vec::new();
    for node in path {
        let (i, j) = ids[node - 1];
        let seg = &groups[i][j];
        match merged.last_mut() {
            Some(last) if last.mode == seg.mode => last.data.push_str(&seg.data),
            _ => merged.push(seg.clone()),
        }
    }
    merged
        .into_iter()
        .map(|s| Seg::new(s.mode, s.data))
        .collect()
}

/// node-qrcode's `getBestMask` score over a finished symbol.
fn penalty(qr: &QrCode) -> u32 {
    let size = qr.size();
    let get = |row: i32, col: i32| qr.get_module(col, row) as u32;
    let mut points = 0;
    // N1
    for row in 0..size {
        let (mut same_col, mut same_row) = (0u32, 0u32);
        let (mut last_col, mut last_row) = (None, None);
        for col in 0..size {
            let m = get(row, col);
            if Some(m) == last_col {
                same_col += 1;
            } else {
                if same_col >= 5 {
                    points += 3 + (same_col - 5);
                }
                last_col = Some(m);
                same_col = 1;
            }
            let m = get(col, row);
            if Some(m) == last_row {
                same_row += 1;
            } else {
                if same_row >= 5 {
                    points += 3 + (same_row - 5);
                }
                last_row = Some(m);
                same_row = 1;
            }
        }
        if same_col >= 5 {
            points += 3 + (same_col - 5);
        }
        if same_row >= 5 {
            points += 3 + (same_row - 5);
        }
    }
    // N2
    let mut blocks = 0;
    for row in 0..size - 1 {
        for col in 0..size - 1 {
            let sum = get(row, col) + get(row, col + 1) + get(row + 1, col) + get(row + 1, col + 1);
            if sum == 4 || sum == 0 {
                blocks += 1;
            }
        }
    }
    points += blocks * 3;
    // N3
    let mut finders = 0;
    for row in 0..size {
        let (mut bits_col, mut bits_row) = (0u32, 0u32);
        for col in 0..size {
            bits_col = ((bits_col << 1) & 0x7FF) | get(row, col);
            if col >= 10 && (bits_col == 0x5D0 || bits_col == 0x05D) {
                finders += 1;
            }
            bits_row = ((bits_row << 1) & 0x7FF) | get(col, row);
            if col >= 10 && (bits_row == 0x5D0 || bits_row == 0x05D) {
                finders += 1;
            }
        }
    }
    points += finders * 40;
    // N4
    let total = (size * size) as f64;
    let dark: f64 = (0..size)
        .flat_map(|r| (0..size).map(move |c| (r, c)))
        .map(|(r, c)| get(r, c) as f64)
        .sum();
    let k = ((dark * 100.0 / total) / 5.0).ceil() - 10.0;
    points + (k.abs() as u32) * 10
}

fn encode(url: &str) -> Option<QrCode> {
    let estimated = best_version(&raw_split(url)).unwrap_or(40);
    let segs = optimize(url, estimated);
    let version = Version::new(best_version(&segs)? as u8);
    let segments: Vec<QrSegment> = segs
        .iter()
        .map(|s| match s.mode {
            Mode::Numeric => QrSegment::make_numeric(&s.data),
            Mode::Alphanumeric => QrSegment::make_alphanumeric(&s.data),
            Mode::Byte => QrSegment::make_bytes(s.data.as_bytes()),
        })
        .collect();
    let mut best: Option<(u32, QrCode)> = None;
    for mask in 0..8u8 {
        let qr = QrCode::encode_segments_advanced(
            &segments,
            QrCodeEcc::Medium,
            version,
            version,
            Some(Mask::new(mask)),
            false,
        )
        .ok()?;
        let score = penalty(&qr);
        if best.as_ref().is_none_or(|(low, _)| score < *low) {
            best = Some((score, qr));
        }
    }
    best.map(|(_, qr)| qr)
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

    /// node-qrcode's own output (tests/fixtures/pair-page/qr.json, from generate.mts).
    #[test]
    fn matches_node_qrcode_byte_for_byte() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/pair-page/qr.json");
        let cases: Vec<serde_json::Value> =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert!(cases.len() >= 5);
        for case in cases {
            let url = case["url"].as_str().unwrap();
            assert_eq!(svg(url).as_deref(), case["svg"].as_str(), "svg {url}");
            assert_eq!(
                terminal(url).as_deref(),
                case["terminal"].as_str(),
                "terminal {url}"
            );
        }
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
