use miniz_oxide::inflate::{decompress_to_vec_with_limit, decompress_to_vec_zlib_with_limit};

const LONGEST_BODY: usize = 64 * 1024 * 1024;

/// Undoes the `Content-Encoding` a server applied although the CLI asked for `identity`.
pub fn decompress(encoding: &str, body: Vec<u8>) -> Option<Vec<u8>> {
    match encoding.trim().to_ascii_lowercase().as_str() {
        "" | "identity" => Some(body),
        "gzip" | "x-gzip" => gunzip(&body),
        "deflate" => decompress_to_vec_zlib_with_limit(&body, LONGEST_BODY).ok(),
        _ => None,
    }
}

fn gunzip(body: &[u8]) -> Option<Vec<u8>> {
    let (&[0x1f, 0x8b, 8, flags, _, _, _, _, _, _], mut rest) = body.split_first_chunk::<10>()? else { return None };
    if flags & 4 != 0 {
        let (length, tail) = rest.split_first_chunk::<2>()?;
        rest = tail.get(usize::from(u16::from_le_bytes(*length))..)?;
    }
    for flag in [8, 16] {
        if flags & flag != 0 {
            let end = rest.iter().position(|byte| *byte == 0)?;
            rest = &rest[end + 1..];
        }
    }
    if flags & 2 != 0 {
        rest = rest.get(2..)?;
    }
    let (packed, trailer) = rest.split_last_chunk::<8>()?;
    let text = decompress_to_vec_with_limit(packed, LONGEST_BODY).ok()?;
    let length = u32::from_le_bytes([trailer[4], trailer[5], trailer[6], trailer[7]]);
    (u32::try_from(text.len()) == Ok(length)).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::decompress;

    #[test]
    fn bodies_decode_by_their_content_encoding() {
        assert_eq!(decompress("identity", b"{}".to_vec()).unwrap(), b"{}");
        let head = [0x1f, 0x8b, 8, 8, 0, 0, 0, 0, 0, 0, b'a', 0];
        let stored = [1, 2, 0, 0xfd, 0xff, b'{', b'}'];
        let gzip = [&head[..], &stored[..], &[0, 0, 0, 0, 2, 0, 0, 0][..]].concat();
        assert_eq!(decompress("gzip", gzip.clone()).unwrap(), b"{}");
        assert!(decompress("gzip", gzip[..gzip.len() - 1].to_vec()).is_none());
        assert!(decompress("br", b"{}".to_vec()).is_none());
    }
}
