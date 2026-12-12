use std::str::FromStr;

use serde::Serialize;

use crate::error::TgsError;

/// Maximum Telegram text length in Unicode scalar values.
pub const TELEGRAM_TEXT_LIMIT: usize = 4096;

/// Supported Telegram formatting modes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum ParseMode {
    /// Unformatted text that may be split safely.
    Plain,
    /// Telegram HTML formatting.
    Html,
    /// Telegram MarkdownV2 formatting.
    MarkdownV2,
}

impl ParseMode {
    /// Raw input byte budget before parsing. Telegram's Bot API accepts up to
    /// 32 KiB of formatted source before it expands entities and checks the text.
    pub fn input_limit(self, max_chunks: usize) -> usize {
        match self {
            Self::Plain => crate::input::message_limit(max_chunks),
            Self::Html | Self::MarkdownV2 => 32 * 1024,
        }
    }

    /// Returns the Telegram API name, or none for plain text.
    pub const fn telegram_name(self) -> Option<&'static str> {
        match self {
            Self::Plain => None,
            Self::Html => Some("HTML"),
            Self::MarkdownV2 => Some("MarkdownV2"),
        }
    }
}

impl FromStr for ParseMode {
    type Err = TgsError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "plain" => Ok(Self::Plain),
            "html" => Ok(Self::Html),
            "markdown-v2" => Ok(Self::MarkdownV2),
            _ => Err(TgsError::usage(
                "invalid parse mode; expected plain, html, or markdown-v2",
            )),
        }
    }
}

/// Validates and splits a message before any network request.
pub fn prepare_message(
    message: &str,
    parse_mode: ParseMode,
    max_chunks: usize,
) -> Result<Vec<String>, TgsError> {
    prepare(message, "", 0, parse_mode, max_chunks)
}

/// Prepares messages with a generated header while preserving Telegram limits.
pub(crate) fn prepare_labeled_message(
    message: &str,
    header: &str,
    parse_mode: ParseMode,
    max_chunks: usize,
) -> Result<Vec<String>, TgsError> {
    let prefix = format!("{header}\n");
    let prefix_chars = prefix.chars().count();
    let encoded = match parse_mode {
        ParseMode::Plain => prefix,
        ParseMode::Html => crate::escape_html(&prefix),
        ParseMode::MarkdownV2 => crate::escape_markdown_v2(&prefix),
    };
    prepare(message, &encoded, prefix_chars, parse_mode, max_chunks)
}

fn prepare(
    message: &str,
    prefix: &str,
    prefix_chars: usize,
    mode: ParseMode,
    max_chunks: usize,
) -> Result<Vec<String>, TgsError> {
    if max_chunks == 0 {
        return Err(TgsError::usage("--max-chunks must be greater than zero"));
    }
    let byte_limit = mode.input_limit(max_chunks);
    let capacity = TELEGRAM_TEXT_LIMIT.saturating_sub(prefix_chars);
    if mode != ParseMode::Plain {
        if prefix.len().saturating_add(message.len()) > byte_limit {
            return Err(TgsError::usage(
                "formatted source including the label exceeds the 32 KiB input limit",
            ));
        }
        validate_text(message)?;
        let literal = if prefix.is_empty() {
            message.trim()
        } else {
            message.trim_end()
        };
        validate_literal(literal, mode, capacity)?;
        // Telegram parses HTML/Markdown before applying its 4096-character
        // limit. Splitting here could break an entity or its markup.
        return Ok(vec![format!("{prefix}{message}")]);
    }

    if message.len() > byte_limit {
        return Err(TgsError::usage(
            "message exceeds the input size limit for --max-chunks (absolute maximum 16 MiB)",
        ));
    }
    validate_text(message)?;
    if capacity == 0 {
        return Err(TgsError::usage(
            "generated message label leaves no room for message text",
        ));
    }
    let count = message.chars().count();
    if count <= capacity {
        return Ok(vec![format!("{prefix}{message}")]);
    }
    if count.div_ceil(capacity) > max_chunks {
        return Err(TgsError::usage(format!(
            "message exceeds --max-chunks {max_chunks}"
        )));
    }
    let bodies = split_plain_at(message, capacity, max_chunks)?;
    if prefix.is_empty() {
        return Ok(bodies);
    }
    Ok(bodies
        .into_iter()
        .map(|body| format!("{prefix}{body}"))
        .collect())
}

// No markup can collapse these literal bodies. Leave actual entity parsing
// to Telegram so expanded source and long URLs remain valid.
fn validate_literal(text: &str, mode: ParseMode, capacity: usize) -> Result<(), TgsError> {
    let markup = match mode {
        ParseMode::Plain => false,
        ParseMode::Html => text.contains(['<', '&']),
        ParseMode::MarkdownV2 => text.contains(['\\', '_', '*', '[', '~', '`', '>', '|']),
    };
    if !markup && text.chars().count() > capacity {
        return Err(TgsError::usage("formatted message exceeds 4096 characters"));
    }
    Ok(())
}

/// Validate already prepared chunks without changing their boundaries.
pub(crate) fn validate_chunk(text: &str, mode: ParseMode) -> Result<(), TgsError> {
    validate_text(text)?;
    if mode == ParseMode::Plain {
        if text.chars().count() > TELEGRAM_TEXT_LIMIT {
            return Err(TgsError::usage("plain text chunk exceeds 4096 characters"));
        }
    } else {
        if text.len() > mode.input_limit(1) {
            return Err(TgsError::usage(
                "formatted source exceeds the 32 KiB input limit",
            ));
        }
        validate_literal(text.trim(), mode, TELEGRAM_TEXT_LIMIT)?;
    }
    Ok(())
}

/// Rejects non-text input before delivery; tabs and line endings remain supported.
pub(crate) fn validate_text(message: &str) -> Result<(), TgsError> {
    if message
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
    {
        return Err(TgsError::usage(
            "message contains unsupported control characters; remove them (for example, disable colored command output)",
        ));
    }
    if message.chars().all(is_blank) {
        return Err(TgsError::usage("message must not be empty"));
    }
    Ok(())
}

// Telegram normalizes or treats these as empty in clean_input_string and
// strip_empty_characters: https://github.com/tdlib/td/blob/master/td/telegram/misc.cpp
// Only classify them here; never remove bytes from the user's message. In
// particular, joiners inside emoji and combining marks stay untouched.
fn is_blank(c: char) -> bool {
    c.is_whitespace()
        || matches!(c,
            '\u{030a}' | '\u{0333}' | '\u{033f}' | '\u{180e}'
            | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2800}' | '\u{feff}' | '\u{fffc}' | '\u{e0000}'..='\u{e007f}'
        )
}

fn split_plain_at(message: &str, limit: usize, max_chunks: usize) -> Result<Vec<String>, TgsError> {
    if let Some(chunks) = split_at_newlines(message, limit, max_chunks) {
        return Ok(chunks);
    }
    shortest_partition(message, limit, max_chunks)
}

// Prefer the last newline in each window when that partition is feasible.
fn split_at_newlines(mut text: &str, limit: usize, cap: usize) -> Option<Vec<String>> {
    let mut result = Vec::new();
    while !text.is_empty() {
        let end = match text.char_indices().nth(limit) {
            Some((upper, _)) => text[..upper].rfind('\n').map_or(upper, |i| i + 1),
            None => text.len(),
        };
        let (chunk, rest) = text.split_at(end);
        if result.len() == cap || chunk.chars().all(is_blank) {
            return None;
        }
        result.push(chunk.to_owned());
        text = rest;
    }
    Some(result)
}

// Breadth-first search over character boundaries. From each reachable start,
// inspect only *new* ends in its window. Earlier starts reach those ends in
// fewer or equal chunks. An end skipped for being blank cannot become valid
// from a later start. Each character is therefore examined only once here.
fn shortest_partition(text: &str, limit: usize, cap: usize) -> Result<Vec<String>, TgsError> {
    let mut chars = text.chars().peekable();
    // At each boundary store the length of its last chunk (at most 4096).
    // Zero denotes an unreachable boundary, except for the initial boundary.
    let mut lengths = vec![0_u16];
    let mut last_visible_end = 0;
    let mut start = 0;
    while start < lengths.len() && chars.peek().is_some() {
        if start == 0 || lengths[start] != 0 {
            while lengths.len() - start <= limit {
                let Some(c) = chars.next() else { break };
                let end = lengths.len();
                if !is_blank(c) {
                    last_visible_end = end;
                }
                lengths.push(if last_visible_end > start {
                    (end - start) as u16
                } else {
                    0
                });
            }
        }
        start += 1;
    }
    if chars.peek().is_some() || lengths.last() == Some(&0) {
        return Err(TgsError::usage(
            "message would contain a whitespace-only or invisible chunk; remove excess whitespace before sending",
        ));
    }

    let mut result = Vec::new();
    let mut position = lengths.len() - 1;
    let mut bytes_end = text.len();
    let mut reverse = text.char_indices().rev();
    while position > 0 {
        if result.len() == cap {
            return Err(TgsError::usage(format!(
                "message exceeds --max-chunks {cap}"
            )));
        }
        let length = usize::from(lengths[position]);
        let (bytes_start, _) = reverse
            .nth(length - 1)
            .ok_or_else(|| TgsError::usage("cannot locate message chunk boundary"))?;
        result.push(text[bytes_start..bytes_end].to_owned());
        position -= length;
        bytes_end = bytes_start;
    }
    result.reverse();
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_modes_map_to_the_exact_telegram_api_values() {
        assert_eq!(ParseMode::Plain.telegram_name(), None);
        assert_eq!(ParseMode::Html.telegram_name(), Some("HTML"));
        assert_eq!(ParseMode::MarkdownV2.telegram_name(), Some("MarkdownV2"));
    }

    #[test]
    fn exact_limit_is_one_chunk() {
        let message = "a".repeat(TELEGRAM_TEXT_LIMIT);
        let chunks = prepare_message(&message, ParseMode::Plain, 1).expect("chunks");
        assert_eq!(chunks, [message]);
    }

    #[test]
    fn unsupported_controls_are_rejected_even_after_a_full_chunk() {
        for control in ['\0', '\u{8}', '\u{1b}', '\u{7f}', '\u{9b}'] {
            let message = format!("{}{control}", "a".repeat(TELEGRAM_TEXT_LIMIT));
            for mode in [ParseMode::Plain, ParseMode::Html, ParseMode::MarkdownV2] {
                for result in [
                    prepare_message(&message, mode, 3),
                    prepare_labeled_message(&message, "[tgs · host]", mode, 3),
                ] {
                    let error = result.expect_err("control preflight");
                    assert_eq!(error.exit_code(), 2);
                    assert!(error.message().contains("control characters"));
                    assert!(!error.message().contains(control));
                }
            }
        }
        let message = "text\twith\r\nline endings";
        assert_eq!(
            prepare_message(message, ParseMode::Plain, 1).expect("text"),
            [message]
        );
    }

    #[test]
    fn telegram_empty_characters_cannot_form_a_body_or_a_separate_chunk() {
        for blank in [
            '\u{030a}',
            '\u{0333}',
            '\u{033f}',
            '\u{180e}',
            '\u{200b}',
            '\u{200d}',
            '\u{202e}',
            '\u{2800}',
            '\u{feff}',
            '\u{fffc}',
            '\u{e007f}',
        ] {
            let tail = blank.to_string();
            assert!(prepare_message(&tail, ParseMode::Plain, 1).is_err());
            assert!(prepare_labeled_message(&tail, "[tgs · host]", ParseMode::Plain, 1).is_err());
            let message = format!("{}{tail}", "a".repeat(TELEGRAM_TEXT_LIMIT));
            let chunks = prepare_message(&message, ParseMode::Plain, 2).expect("rebalance");
            assert_eq!(chunks.concat(), message);
            assert!(chunks.iter().all(|chunk| chunk.contains('a')));
        }
        let emoji = "👩\u{200d}💻";
        assert_eq!(
            prepare_message(emoji, ParseMode::Plain, 1).expect("emoji"),
            [emoji]
        );
    }

    #[test]
    fn long_blank_runs_are_distributed_when_a_valid_partition_exists() {
        for header in [None, Some("[tgs · host]")] {
            let capacity = TELEGRAM_TEXT_LIMIT - header.map_or(0, |h| h.chars().count() + 1);
            let message = format!("{}{}b", "é".repeat(capacity), " ".repeat(capacity));
            let chunks = match header {
                None => prepare_message(&message, ParseMode::Plain, 3),
                Some(h) => prepare_labeled_message(&message, h, ParseMode::Plain, 3),
            }
            .expect("valid three-chunk partition");
            assert_eq!(chunks.len(), 3);
            let bodies: Vec<_> = chunks
                .iter()
                .map(|chunk| match header {
                    None => chunk.as_str(),
                    Some(h) => chunk.strip_prefix(&format!("{h}\n")).expect("header"),
                })
                .collect();
            assert_eq!(bodies.concat(), message);
            assert!(bodies.iter().all(|body| !body.trim().is_empty()));
            assert!(
                chunks
                    .iter()
                    .all(|chunk| chunk.chars().count() <= TELEGRAM_TEXT_LIMIT)
            );
        }
    }

    #[test]
    fn whitespace_across_two_boundaries_allows_a_three_part_message() {
        let limit = TELEGRAM_TEXT_LIMIT;
        let message = format!("{}{}b ", "é".repeat(limit), " ".repeat(limit - 1));
        let chunks = prepare_message(&message, ParseMode::Plain, 3).expect("feasible partition");
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks.concat(), message);
        assert!(
            chunks
                .iter()
                .all(|s| !s.trim().is_empty() && s.chars().count() <= limit)
        );
        assert!(prepare_message(&message, ParseMode::Plain, 2).is_err());
    }

    #[test]
    fn small_exhaustive_splits_accept_every_feasible_chunk_budget() {
        let alphabet = ['a', ' ', '\n', '😀'];
        for mut code in 0..4096 {
            let chars: Vec<_> = (0..6)
                .map(|_| {
                    let c = alphabet[code % alphabet.len()];
                    code /= alphabet.len();
                    c
                })
                .collect();
            for size in 1..=chars.len() {
                let chars = &chars[..size];
                let message: String = chars.iter().collect();
                for limit in 1..=5 {
                    // Independent exhaustive partition oracle for this short input.
                    let mut minimum = vec![usize::MAX; chars.len() + 1];
                    minimum[chars.len()] = 0;
                    for start in (0..chars.len()).rev() {
                        for end in start + 1..=(start + limit).min(chars.len()) {
                            if chars[start..end].iter().any(|c| !c.is_whitespace()) {
                                minimum[start] = minimum[start].min(minimum[end].saturating_add(1));
                            }
                        }
                    }
                    for cap in 1..=6 {
                        let result = split_plain_at(&message, limit, cap);
                        assert_eq!(
                            result.is_ok(),
                            minimum[0] <= cap,
                            "input {message:?}, limit {limit}, cap {cap}"
                        );
                        if let Ok(chunks) = result {
                            assert_eq!(chunks.concat(), message);
                            assert!(chunks.len() <= cap);
                            assert!(
                                chunks.iter().all(|chunk| chunk.chars().count() <= limit
                                    && !chunk.trim().is_empty())
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn whitespace_boundaries_keep_text_in_each_chunk_and_preserve_input() {
        for message in [
            format!("{}\n", "a".repeat(TELEGRAM_TEXT_LIMIT)),
            format!("{}\r\n", "😀".repeat(TELEGRAM_TEXT_LIMIT)),
            format!("\n{}", "é".repeat(TELEGRAM_TEXT_LIMIT)),
            format!("a\n{}b", " ".repeat(TELEGRAM_TEXT_LIMIT)),
        ] {
            let chunks = prepare_message(&message, ParseMode::Plain, 3).expect("chunks");
            assert_eq!(chunks.concat(), message);
            assert!(chunks.iter().all(|chunk| !chunk.trim().is_empty()));
            assert!(
                chunks
                    .iter()
                    .all(|chunk| chunk.chars().count() <= TELEGRAM_TEXT_LIMIT)
            );
        }
    }

    #[test]
    fn unsendable_whitespace_is_rejected_before_delivery_with_or_without_labels() {
        for message in [
            " \r\n\t\u{2003}".to_owned(),
            format!("a{}", " ".repeat(TELEGRAM_TEXT_LIMIT * 2)),
        ] {
            assert_eq!(
                prepare_message(&message, ParseMode::Plain, 10)
                    .expect_err("blank chunk")
                    .exit_code(),
                2
            );
            assert_eq!(
                prepare_labeled_message(&message, "[tgs · host]", ParseMode::Plain, 10)
                    .expect_err("blank body")
                    .exit_code(),
                2
            );
        }
    }

    #[test]
    fn labeled_newline_tails_do_not_create_label_only_notifications() {
        let header = "[tgs · host]";
        let prefix = format!("{header}\n");
        let message = format!(
            "{}\n",
            "x".repeat(TELEGRAM_TEXT_LIMIT - prefix.chars().count())
        );
        let chunks =
            prepare_labeled_message(&message, header, ParseMode::Plain, 2).expect("chunks");
        let bodies: Vec<_> = chunks
            .iter()
            .map(|chunk| chunk.strip_prefix(&prefix).expect("label"))
            .collect();
        assert_eq!(bodies.concat(), message);
        assert!(bodies.iter().all(|body| !body.trim().is_empty()));
    }

    #[test]
    fn small_exhaustive_splits_preserve_unicode_and_never_emit_blank_chunks() {
        let alphabet = ['a', ' ', '\n', '😀'];
        for mut code in 0..4096 {
            let mut message = String::new();
            for _ in 0..6 {
                message.push(alphabet[code % alphabet.len()]);
                code /= alphabet.len();
            }
            for limit in 1..=5 {
                if let Ok(chunks) = split_plain_at(&message, limit, 6) {
                    assert_eq!(chunks.concat(), message);
                    assert!(chunks.len() <= 6);
                    assert!(chunks.iter().all(|chunk| {
                        !chunk.trim().is_empty() && chunk.chars().count() <= limit
                    }));
                }
            }
        }
    }

    #[test]
    fn splits_on_unicode_scalar_boundaries() {
        let message = "😀".repeat(TELEGRAM_TEXT_LIMIT + 1);
        let chunks = prepare_message(&message, ParseMode::Plain, 2).expect("chunks");
        assert_eq!(chunks[0].chars().count(), TELEGRAM_TEXT_LIMIT);
        assert_eq!(chunks[1], "😀");
        assert_eq!(chunks.concat(), message);
    }

    #[test]
    fn prefers_the_last_newline_within_limit() {
        let message = format!("{}\n{}", "a".repeat(4000), "b".repeat(200));
        let chunks = prepare_message(&message, ParseMode::Plain, 2).expect("chunks");
        assert_eq!(chunks[0].chars().count(), 4001);
        assert!(chunks[0].ends_with('\n'));
        assert_eq!(chunks.concat(), message);
    }

    #[test]
    fn long_line_is_split_at_limit() {
        let message = "é".repeat(TELEGRAM_TEXT_LIMIT * 2 + 1);
        let chunks = prepare_message(&message, ParseMode::Plain, 3).expect("chunks");
        assert_eq!(
            chunks
                .iter()
                .map(|chunk| chunk.chars().count())
                .collect::<Vec<_>>(),
            [4096, 4096, 1]
        );
    }

    // A long link target consumes source bytes while the rendered text is one character.
    fn padded_link(mode: ParseMode, bytes: usize) -> String {
        let (start, end) = match mode {
            ParseMode::Html => (r#"<a href="https://example.com/"#, r#"">x</a>"#),
            ParseMode::MarkdownV2 => ("[x](https://example.com/", ")"),
            ParseMode::Plain => unreachable!("formatted fixture"),
        };
        format!(
            "{start}{}{end}",
            "a".repeat(bytes - start.len() - end.len())
        )
    }

    #[test]
    fn formatted_lengths_apply_to_raw_bytes_before_telegram_parses_entities() {
        for (mode, source) in [
            (ParseMode::Html, "&amp;".repeat(4000)),
            (ParseMode::MarkdownV2, r"\!".repeat(4096)),
        ] {
            assert_eq!(
                prepare_message(&source, mode, 1).expect("one request"),
                [source]
            );
            assert!(prepare_message(&"é".repeat(4097), mode, 1).is_err());
            let raw = padded_link(mode, mode.input_limit(1));
            assert!(prepare_message(&raw, mode, 1).is_ok());
            assert!(prepare_message(&format!("{raw}é"), mode, 10).is_err());
        }
    }

    #[test]
    fn does_not_split_a_final_fitting_chunk_at_its_last_newline() {
        let message = format!("{}b\nc", "a".repeat(TELEGRAM_TEXT_LIMIT));
        let chunks = prepare_message(&message, ParseMode::Plain, 2).expect("chunks");
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0], "a".repeat(TELEGRAM_TEXT_LIMIT));
        assert_eq!(chunks[1], "b\nc");
        assert_eq!(chunks.concat(), message);
    }

    #[test]
    fn rejects_chunk_cap_before_sending() {
        let message = "x".repeat(TELEGRAM_TEXT_LIMIT + 1);
        let error = prepare_message(&message, ParseMode::Plain, 1).expect_err("cap");
        assert_eq!(error.exit_code(), 2);
    }

    #[test]
    fn labeled_plain_text_reserves_header_space_on_every_chunk() {
        let header = "[ci · runner]";
        let capacity = TELEGRAM_TEXT_LIMIT - header.chars().count() - 1;
        let message = "x".repeat(capacity + 1);
        let chunks =
            prepare_labeled_message(&message, header, ParseMode::Plain, 2).expect("labeled chunks");
        assert_eq!(chunks.len(), 2);
        assert!(
            chunks
                .iter()
                .all(|chunk| chunk.starts_with("[ci · runner]\n"))
        );
        assert_eq!(chunks[0].chars().count(), TELEGRAM_TEXT_LIMIT);
        assert_eq!(chunks[1], "[ci · runner]\nx");
    }

    #[test]
    fn labeled_splitting_prefers_newlines_with_reduced_capacity() {
        let header = "[tgs · host]";
        let capacity = TELEGRAM_TEXT_LIMIT - header.chars().count() - 1;
        let message = format!("{}\n{}", "a".repeat(capacity - 10), "b".repeat(20));
        let chunks =
            prepare_labeled_message(&message, header, ParseMode::Plain, 2).expect("labeled chunks");
        assert!(chunks[0].ends_with('\n'));
        assert_eq!(chunks[0].chars().count(), TELEGRAM_TEXT_LIMIT - 9);
        let bodies = chunks
            .iter()
            .map(|chunk| chunk.strip_prefix(&format!("{header}\n")).expect("header"))
            .collect::<String>();
        assert_eq!(bodies, message);
    }

    #[test]
    fn labeled_boundaries_and_chunk_cap_are_checked() {
        let header = "[tgs · host]";
        let capacity = TELEGRAM_TEXT_LIMIT - header.chars().count() - 1;
        let exact = prepare_labeled_message(&"é".repeat(capacity), header, ParseMode::Plain, 1)
            .expect("exact boundary");
        assert_eq!(exact[0].chars().count(), TELEGRAM_TEXT_LIMIT);

        let error = prepare_labeled_message(&"x".repeat(capacity + 1), header, ParseMode::Plain, 1)
            .expect_err("chunk cap");
        assert!(error.message().contains("--max-chunks"));
    }

    #[test]
    fn formatted_labeled_messages_are_unsplittable() {
        let header = "[source · device]";
        for mode in [ParseMode::Html, ParseMode::MarkdownV2] {
            let encoded = match mode {
                ParseMode::MarkdownV2 => r"\[source · device\]",
                _ => header,
            };
            let raw = padded_link(mode, mode.input_limit(1) - encoded.len() - 1);
            let one = prepare_labeled_message(&raw, header, mode, 1).expect("exact raw byte limit");
            assert_eq!(one, [format!("{encoded}\n{raw}")]);
            assert!(prepare_labeled_message(&format!("{raw}x"), header, mode, 10).is_err());
        }
    }
}
