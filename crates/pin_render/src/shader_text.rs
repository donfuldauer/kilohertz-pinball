//! Compile-time packing of the long WGSL modules for the browser.

/// Keep the source through the last code byte of each line and its
/// newline. Leave modules containing block comments entirely alone
/// so a `//` inside one cannot hide a closing delimiter.
pub(crate) const fn without_comments<const N: usize>(src: &[u8]) -> ([u8; N], usize) {
    let mut out = [0; N];
    let (mut i, mut len) = (0, 0);
    while i < src.len() {
        if src[i] == b'/' && i + 1 < src.len() {
            if src[i + 1] == b'*' {
                out.split_at_mut(src.len()).0.copy_from_slice(src);
                return (out, src.len());
            }
            if src[i + 1] == b'/' {
                while i < src.len() && src[i] != b'\n' && src[i] != b'\r' {
                    i += 1;
                }
                continue;
            }
        }
        out[len] = src[i];
        i += 1;
        len += 1;
    }
    (out, len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_preserve_lines_and_division() {
        const INPUT: &str = "// 光\r\nlet a = b / c; // √\n// end";
        const DATA: ([u8; INPUT.len()], usize) = without_comments(INPUT.as_bytes());
        assert_eq!(&DATA.0[..DATA.1], b"\r\nlet a = b / c; \n");
        const BLOCK: &[u8] = b"/* // */ let x = 2;";
        assert_eq!(without_comments::<{ BLOCK.len() }>(BLOCK).0, BLOCK);
    }

    #[test]
    fn browser_modules_keep_every_code_line_and_parse() {
        for &(name, source) in crate::pbr::shader_sources()
            .iter()
            .chain(crate::post::shader_sources())
        {
            let (bytes, len) = without_comments::<65536>(source.as_bytes());
            let code = std::str::from_utf8(&bytes[..len]).unwrap();
            let expected = source
                .split_inclusive('\n')
                .map(|line| {
                    line.split_once("//").map_or_else(
                        || line.to_owned(),
                        |(body, _)| {
                            format!("{body}{}", if line.ends_with('\n') { "\n" } else { "" })
                        },
                    )
                })
                .collect::<String>();
            assert_eq!(code, expected, "{name}");
            naga::front::wgsl::parse_str(code).unwrap_or_else(|e| panic!("{name}: {e}"));
        }
    }
}
