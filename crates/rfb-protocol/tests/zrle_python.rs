//! ZRLE independence cross-check: our encoder's output is decoded with
//! Python's zlib (stdlib) — a second implementation of the inflate half —
//! then parsed per RFC 6143 §7.7.4 grammar by hand in Python. If our Rust
//! encoder wrote malformed grammar, the Python parse fails.

use rfb_protocol::fixture::pattern_frame;
use rfb_protocol::zrle::encode_rect;

#[test]
fn zrle_stream_inflates_and_parses_with_python_zlib() {
    let (w, h) = (128u16, 64u16);
    let rgba = pattern_frame(w, h, 0);
    let zrle = encode_rect(&rgba, w, h, &|px, out| {
        out.push(px[2]);
        out.push(px[1]);
        out.push(px[0]);
        out.push(0); // server_default LE BGRX
    });
    let b64 = base64_encode(&zrle);

    let script = r#"
import sys, zlib, base64, struct

data = base64.b64decode(sys.stdin.read().strip())
pos = 0
W, H = 128, 64
out = bytearray(W * H * 4)
TILE = 64

def tile_dims(tx, ty):
    tw = min(TILE, W - tx * TILE)
    th = min(TILE, H - ty * TILE)
    return tw, th

def read_bytes(n):
    global pos
    b = data[pos:pos + n]
    assert len(b) == n, f"stream ended: need {n}, have {len(b)} at {pos}"
    pos += n
    return b

for ty in range(0, H // TILE):
    for tx in range(0, W // TILE):
        tw, th = tile_dims(tx, ty)
        # One zlib stream per tile (RFC 6143 §7.7.4): decompressobj tells us
        # exactly where the stream ended (unused_data).
        d = zlib.decompressobj()
        raw = d.decompress(data[pos:])
        assert d.eof, "tile zlib stream incomplete"
        pos += len(data[pos:]) - len(d.unused_data)
        rpos = 0
        sub = raw[rpos]; rpos += 1
        if sub == 1:  # solid
            px = raw[rpos:rpos+4]; rpos += 4
            fill = bytes([px[2], px[1], px[0], 255])  # BGRX -> RGBA
            for row in range(th):
                for col in range(tw):
                    x, y = tx*TILE+col, ty*TILE+row
                    i = (y*W + x) * 4
                    out[i:i+4] = fill
        elif 2 <= sub <= 16:  # packed palette
            palette = []
            for _ in range(sub):
                px = raw[rpos:rpos+4]; rpos += 4
                palette.append(bytes([px[2], px[1], px[0], 255]))
            bits = {2:1, 3:2, 4:2}.get(sub) or (sub-1).bit_length()
            total = tw * th
            for k in range(total):
                acc_pos = rpos + (k * bits) // 8
                bit_off = (k * bits) % 8
                val = (raw[acc_pos] >> (8 - bit_off - bits)) & ((1 << bits) - 1)
                assert val < sub, f"palette index {val} >= {sub}"
                x, y = tx*TILE + (k % tw), ty*TILE + (k // tw)
                i = (y*W + x) * 4
                out[i:i+4] = palette[val]
            rpos += (total * bits + 7) // 8
        elif sub == 128:  # plain RLE, no palette
            remaining = tw * th
            idx = 0
            while remaining > 0:
                length = 0
                while True:
                    b = raw[rpos]; rpos += 1
                    length += b + 1
                    if b != 255:
                        break
                px = raw[rpos:rpos+4]; rpos += 4
                fill = bytes([px[2], px[1], px[0], 255])
                for _ in range(length):
                    x, y = tx*TILE + (idx % tw), ty*TILE + (idx // tw)
                    i = (y*W + x) * 4
                    out[i:i+4] = fill
                    idx += 1; remaining -= 1
                    if remaining == 0:
                        break
        else:
            raise AssertionError(f"unexpected subencoding {sub} at tile {tx},{ty}")
        assert rpos == len(raw), f"tile grammar: {rpos} != {len(raw)}"

# Independence check: reconstructed frame == the deterministic pattern.
for y in range(H):
    for x in range(W):
        i = (y*W + x) * 4
        if 8 <= y < 24 and 0 <= x < 16:  # frame 0: yellow block at x 0..16
            expect = bytes([255, 255, 0, 255])
        else:
            expect = bytes([x % 256, y % 256, (x + y) % 256, 255])
        got = bytes(out[i:i+4])
        assert got == expect, f"pixel ({x},{y}): {got.hex()} != {expect.hex()}"
assert pos == len(data), f"leftover bytes: {len(data) - pos}"
print("PYTHON-DECODE-OK")
"#;

    let mut child = std::process::Command::new("python3")
        .arg("-c")
        .arg(script)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("spawn python3");
    use std::io::Write as _;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b64.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "python decode failed ({}): {} | stdout: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "PYTHON-DECODE-OK"
    );
}

/// Minimal base64 (no external deps in dev).
fn base64_encode(data: &[u8]) -> String {
    const TBL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(TBL[(n >> 18) as usize & 63] as char);
        out.push(TBL[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            TBL[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TBL[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}
