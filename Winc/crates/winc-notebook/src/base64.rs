//! 最小的标准 base64 解码器，用于解码 notebook 里内嵌的图片。
//!
//! 支持标准字母表（`+`、`/`）和 URL 安全字母表（`-`、`_`），忽略空白，允许省略末尾的 `=`，
//! 也接受 `data:image/png;base64,` 这样的前缀。不接受其他字符。

use std::fmt;

/// base64 解码失败的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Base64Error {
    /// 数据里出现了字母表以外的字符，值为它在输入中的字节偏移。
    InvalidByte(usize),
    /// 有效字符数除以 4 余 1，不可能组成完整的字节。
    InvalidLength,
    /// 解码结果超过调用方给的上限（字节）。
    TooLarge {
        /// 按输入长度估算出的解码后字节数。
        size: usize,
        /// 允许的最大字节数。
        limit: usize,
    },
}

impl fmt::Display for Base64Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Base64Error::InvalidByte(at) => write!(f, "invalid base64 byte at offset {at}"),
            Base64Error::InvalidLength => f.write_str("invalid base64 length"),
            Base64Error::TooLarge { size, limit } => {
                write!(
                    f,
                    "base64 payload too large: {size} bytes exceeds limit {limit}"
                )
            }
        }
    }
}

impl std::error::Error for Base64Error {}

/// 把一个 base64 字符转成 6 位值；不是字母表里的字符时返回 `None`。
fn sextet(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' | b'-' => Some(62),
        b'/' | b'_' => Some(63),
        _ => None,
    }
}

/// 去掉 `data:...;base64,` 前缀（若有），返回真正的 base64 部分。
fn strip_data_uri(input: &str) -> &str {
    let trimmed = input.trim_start();
    if trimmed.len() >= 5
        && trimmed[..5].eq_ignore_ascii_case("data:")
        && let Some(comma) = trimmed.find(',')
    {
        let header = &trimmed[..comma];
        if header.len() >= 7 && header[header.len() - 7..].eq_ignore_ascii_case(";base64") {
            return &trimmed[comma + 1..];
        }
    }
    trimmed
}

/// 解码 `input` 里的 base64 数据；结果超过 `limit` 字节时返回 [`Base64Error::TooLarge`]，
/// 不会分配超过上限的缓冲区。
///
/// # Errors
///
/// 输入含有字母表以外的字符、有效字符数不合法，或解码结果超过 `limit` 字节时返回错误。
pub fn decode(input: &str, limit: usize) -> Result<Vec<u8>, Base64Error> {
    let body = strip_data_uri(input);
    // 先数有效字符数，估算大小并校验长度，再一次性分配输出缓冲区。
    let mut count = 0usize;
    for (offset, &byte) in body.as_bytes().iter().enumerate() {
        match byte {
            b' ' | b'\t' | b'\r' | b'\n' => {}
            b'=' => break,
            other => {
                if sextet(other).is_none() {
                    return Err(Base64Error::InvalidByte(offset));
                }
                count += 1;
            }
        }
    }
    if count % 4 == 1 {
        return Err(Base64Error::InvalidLength);
    }
    let size = count / 4 * 3
        + match count % 4 {
            2 => 1,
            3 => 2,
            _ => 0,
        };
    if size > limit {
        return Err(Base64Error::TooLarge { size, limit });
    }
    let mut out = Vec::with_capacity(size);
    let mut acc = 0u32;
    let mut bits = 0u32;
    for &byte in body.as_bytes() {
        if matches!(byte, b' ' | b'\t' | b'\r' | b'\n') {
            continue;
        }
        // 填充符之后的内容不再解码，与上面统计长度时的 `break` 保持一致。
        if byte == b'=' {
            break;
        }
        let Some(value) = sextet(byte) else {
            // 第一个循环已经检查过，理论到不了这里；保持防御性。
            return Err(Base64Error::InvalidLength);
        };
        acc = (acc << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_rfc4648_vectors() {
        assert_eq!(decode("", 16).unwrap(), b"");
        assert_eq!(decode("Zg==", 16).unwrap(), b"f");
        assert_eq!(decode("Zm8=", 16).unwrap(), b"fo");
        assert_eq!(decode("Zm9v", 16).unwrap(), b"foo");
        assert_eq!(decode("Zm9vYmFy", 16).unwrap(), b"foobar");
    }

    #[test]
    fn accepts_whitespace_url_safe_and_unpadded() {
        assert_eq!(decode("Zm9v\n YmFy\r\n", 16).unwrap(), b"foobar");
        assert_eq!(decode("Zm8", 16).unwrap(), b"fo");
        assert_eq!(decode("--__", 16).unwrap(), vec![0xfb, 0xef, 0xff]);
    }

    #[test]
    fn strips_data_uri_header() {
        assert_eq!(decode("data:image/png;base64,Zm9v", 16).unwrap(), b"foo");
        assert_eq!(
            decode("  DATA:image/svg+xml;base64,Zm8=", 16).unwrap(),
            b"fo"
        );
    }

    #[test]
    fn rejects_bad_input() {
        assert_eq!(decode("Zm9v!", 16), Err(Base64Error::InvalidByte(4)));
        assert_eq!(decode("Z", 16), Err(Base64Error::InvalidLength));
        assert_eq!(
            decode("Zm9v", 2),
            Err(Base64Error::TooLarge { size: 3, limit: 2 })
        );
    }

    #[test]
    fn stops_decoding_at_padding() {
        // `=` 之后的数据不算，既不进入输出，也不能绕过大小上限。
        assert_eq!(decode("Zm9v=AAAA", 3).unwrap(), b"foo");
        assert_eq!(decode("Zm9v\n=Zm9v", 3).unwrap(), b"foo");
        assert_eq!(decode("Zg==AAAA", 1).unwrap(), b"f");
        assert_eq!(
            decode("Zm9v=Zm9v", 2),
            Err(Base64Error::TooLarge { size: 3, limit: 2 })
        );
    }
}
