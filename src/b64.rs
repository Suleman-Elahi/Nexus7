//! Base64 without dependencies: clipboard text travels inside single protocol lines.
const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = |i: usize| *chunk.get(i).unwrap_or(&0);
        let n = ((b(0) as u32) << 16) | ((b(1) as u32) << 8) | b(2) as u32;
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { TABLE[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[n as usize & 63] as char } else { '=' });
    }
    out
}

pub fn decode(text: &str) -> Option<Vec<u8>> {
    let mut val = [0xFFu8; 256];
    for (i, &c) in TABLE.iter().enumerate() {
        val[c as usize] = i as u8;
    }
    let bytes = text.as_bytes();
    if bytes.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks(4) {
        let mut n = 0u32;
        let mut pad = 0;
        for (i, &c) in chunk.iter().enumerate() {
            if c == b'=' {
                if i < 2 {
                    return None;
                }
                pad += 1;
                n <<= 6;
            } else {
                if pad > 0 || val[c as usize] == 0xFF {
                    return None;
                }
                n = (n << 6) | val[c as usize] as u32;
            }
        }
        out.push((n >> 16) as u8);
        if pad < 2 {
            out.push((n >> 8) as u8);
        }
        if pad < 1 {
            out.push(n as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn round_trip() {
        for len in 0..64usize {
            let data: Vec<u8> = (0..len).map(|i| (i * 37 + 11) as u8).collect();
            let enc = super::encode(&data);
            assert_eq!(super::decode(&enc).as_deref(), Some(data.as_slice()), "length {len}");
        }
    }

    #[test]
    fn known_vectors() {
        assert_eq!(super::encode(b""), "");
        assert_eq!(super::encode(b"f"), "Zg==");
        assert_eq!(super::encode(b"fo"), "Zm8=");
        assert_eq!(super::encode(b"foo"), "Zm9v");
        assert_eq!(super::encode(b"hello world"), "aGVsbG8gd29ybGQ=");
        assert_eq!(super::decode("Zm9v").unwrap(), b"foo");
        assert!(super::decode("Zm9").is_none());
        assert!(super::decode("Zm9v!bcd").is_none());
    }

    #[test]
    fn unicode_text() {
        let s = "héllo → «nexus»\nline two";
        assert_eq!(super::decode(&super::encode(s.as_bytes())).unwrap(), s.as_bytes());
    }
}
