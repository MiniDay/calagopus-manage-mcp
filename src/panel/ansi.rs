//! Console-text cleanup.

/// Remove ANSI escape sequences from console text.
///
/// Handles the three forms a Java server's console emits: CSI (`ESC [ … final`), OSC
/// (`ESC ] … BEL` or `ESC ] … ESC \`) and the short charset/two-byte escapes. Written by
/// hand so the crate keeps its dependency list unchanged.
pub(super) fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input.chars().peekable();

    while let Some(character) = rest.next() {
        if character != '\u{1b}' {
            out.push(character);
            continue;
        }

        match rest.peek().copied() {
            // CSI: parameters and intermediates, then one byte in 0x40..=0x7e.
            Some('[') => {
                rest.next();
                for byte in rest.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&byte) {
                        break;
                    }
                }
            }
            // OSC: anything up to BEL or the two-byte string terminator.
            Some(']') => {
                rest.next();
                while let Some(byte) = rest.next() {
                    if byte == '\u{7}' {
                        break;
                    }
                    if byte == '\u{1b}' && rest.peek() == Some(&'\\') {
                        rest.next();
                        break;
                    }
                }
            }
            // Charset designation (ESC ( B and friends) takes one further byte.
            Some('(' | ')' | '*' | '+' | '#' | '%') => {
                rest.next();
                rest.next();
            }
            // Any other two-byte escape.
            Some(_) => {
                rest.next();
            }
            None => {}
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_console_colours() {
        assert_eq!(
            strip_ansi("\u{1b}[33;1m[08:17:11 WARN]: hi\u{1b}[m\r\nplain"),
            "[08:17:11 WARN]: hi\r\nplain"
        );
        assert_eq!(strip_ansi("\u{1b}]0;window title\u{7}after"), "after");
        assert_eq!(strip_ansi("\u{1b}(Bcharset"), "charset");
        assert_eq!(strip_ansi("nothing to strip"), "nothing to strip");
        // A lone escape at the end must not panic or swallow text.
        assert_eq!(strip_ansi("tail\u{1b}"), "tail");
    }
}
