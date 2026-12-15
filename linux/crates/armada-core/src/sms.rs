//! SMS & RCS mirroring wire types, validation, OTP extraction, and Pango formatting.

use serde::{Deserialize, Serialize};

use crate::error::{ArmadaError, Result};
use crate::protocol::MAX_TEXT_MESSAGE_BYTES;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SmsTransport {
    Sms,
    Mms,
    Rcs,
    #[default]
    Notification,
}

impl SmsTransport {
    pub fn label(self) -> &'static str {
        match self {
            Self::Sms => "SMS",
            Self::Mms => "MMS",
            Self::Rcs => "RCS",
            Self::Notification => "Chat",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmsStyleKind {
    Bold,
    Italic,
    Underline,
    Strikethrough,
    Monospace,
    Link,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsStyleSpan {
    pub start: usize,
    pub end: usize,
    pub style: SmsStyleKind,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsAttachmentInfo {
    #[serde(default)]
    pub part_id: Option<String>,
    pub mime_type: String,
    #[serde(default)]
    pub file_name: Option<String>,
    #[serde(default)]
    pub size_bytes: Option<u64>,
    #[serde(default)]
    pub thumbnail_base64: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsMessage {
    pub id: String,
    pub thread_key: String,
    pub sender_name: String,
    #[serde(default)]
    pub sender_address: Option<String>,
    pub is_outgoing: bool,
    pub body: String,
    #[serde(default)]
    pub spans: Vec<SmsStyleSpan>,
    #[serde(default)]
    pub attachments: Vec<SmsAttachmentInfo>,
    pub timestamp_ms: i64,
    #[serde(default)]
    pub transport: SmsTransport,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsConversationSummary {
    pub thread_key: String,
    pub title: String,
    #[serde(default)]
    pub addresses: Vec<String>,
    pub is_group: bool,
    pub last_message_preview: String,
    pub last_timestamp_ms: i64,
    #[serde(default)]
    pub unread_count: u32,
    #[serde(default)]
    pub transport: SmsTransport,
    #[serde(default)]
    pub avatar_hash: Option<String>,
    #[serde(default)]
    pub avatar_png_base64: Option<String>,
    #[serde(default)]
    pub can_reply: bool,
    #[serde(default)]
    pub reply_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsNotificationPayload {
    pub notification_key: String,
    pub thread_key: String,
    pub sender_name: String,
    #[serde(default)]
    pub sender_address: Option<String>,
    pub conversation_title: String,
    #[serde(default)]
    pub addresses: Vec<String>,
    #[serde(default)]
    pub is_group: bool,
    pub body: String,
    #[serde(default)]
    pub spans: Vec<SmsStyleSpan>,
    #[serde(default)]
    pub attachments: Vec<SmsAttachmentInfo>,
    pub timestamp_ms: i64,
    #[serde(default)]
    pub transport: SmsTransport,
    #[serde(default)]
    pub avatar_hash: Option<String>,
    #[serde(default)]
    pub avatar_png_base64: Option<String>,
    #[serde(default)]
    pub can_reply: bool,
    #[serde(default)]
    pub reply_key: Option<String>,
    #[serde(default)]
    pub is_outgoing: bool,
    #[serde(default)]
    pub silent: bool,
    #[serde(default)]
    pub recent_messages: Vec<SmsMessage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsNotificationDismissedPayload {
    pub notification_key: String,
    #[serde(default)]
    pub thread_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsReplyPayload {
    pub request_id: String,
    pub thread_key: String,
    #[serde(default)]
    pub reply_key: Option<String>,
    #[serde(default)]
    pub addresses: Vec<String>,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsReplyResultPayload {
    pub request_id: String,
    pub thread_key: String,
    pub ok: bool,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub transport: Option<SmsTransport>,
    #[serde(default)]
    pub message: Option<SmsMessage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsConversationsRequestPayload {
    pub request_id: String,
    #[serde(default = "default_limit")]
    pub limit: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsConversationsResponsePayload {
    pub request_id: String,
    #[serde(default)]
    pub conversations: Vec<SmsConversationSummary>,
    #[serde(default)]
    pub has_sms_history_permission: bool,
    #[serde(default)]
    pub has_send_sms_permission: bool,
    #[serde(default)]
    pub has_notification_access: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsMessagesRequestPayload {
    pub request_id: String,
    pub thread_key: String,
    #[serde(default = "default_limit")]
    pub limit: u32,
    #[serde(default)]
    pub before_ts_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsMessagesResponsePayload {
    pub request_id: String,
    pub thread_key: String,
    #[serde(default)]
    pub messages: Vec<SmsMessage>,
    #[serde(default)]
    pub has_more: bool,
}

const fn default_limit() -> u32 {
    50
}

/// Validate an SMS/RCS reply body: non-empty, non-blank, and within `MAX_TEXT_MESSAGE_BYTES`.
pub fn validate_sms_reply_text(body: &str) -> Result<()> {
    if body.trim().is_empty() {
        return Err(ArmadaError::InvalidState("SMS reply text is empty".into()));
    }
    if body.len() > MAX_TEXT_MESSAGE_BYTES {
        return Err(ArmadaError::InvalidState(format!(
            "SMS reply text too long ({} > {MAX_TEXT_MESSAGE_BYTES} bytes)",
            body.len()
        )));
    }
    Ok(())
}

/// XML-escape text so it is safe to embed inside Pango markup (`GMarkup`).
pub fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Extract a 4–8 digit verification / OTP code when the message contains OTP context cues.
pub fn extract_otp_code(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    const KEYWORDS: &[&str] = &[
        "code",
        "otp",
        "verify",
        "verification",
        "passcode",
        "pin",
        "security",
        "login",
        "log in",
        "sign-in",
        "sign in",
        "2fa",
        "two-factor",
        "one-time",
        "authenticate",
        "confirm",
    ];
    if !KEYWORDS.iter().any(|kw| lower.contains(kw)) {
        return None;
    }

    // Scan whitespace/punctuation-delimited tokens; strip trailing punctuation and invisible separators.
    let cleaned: String = text
        .chars()
        .filter(|&c| c != '\u{2063}' && c != '\u{200b}')
        .collect();

    for raw_tok in cleaned.split_whitespace() {
        let trimmed = raw_tok.trim_matches(|c: char| {
            !c.is_ascii_alphanumeric() && c != '-'
        });
        if trimmed.is_empty() {
            continue;
        }
        // Support plain 4-8 digits (e.g. 482910) or hyphenated 3-3 / 4-4 (e.g. 123-456)
        let digits_only: String = if trimmed.chars().all(|c| c.is_ascii_digit()) {
            trimmed.to_string()
        } else if let Some((a, b)) = trimmed.split_once('-') {
            if a.len() >= 3 && b.len() >= 3 && a.chars().all(|c| c.is_ascii_digit()) && b.chars().all(|c| c.is_ascii_digit()) {
                format!("{a}{b}")
            } else {
                continue;
            }
        } else {
            continue;
        };

        if (4..=8).contains(&digits_only.len()) {
            // Avoid common 4-digit years unless preceded/surrounded by clearer non-year cues
            if digits_only.len() == 4 {
                if let Ok(year) = digits_only.parse::<u32>() {
                    if (1900..=2099).contains(&year) && !lower.contains("pin") && !lower.contains("otp") && !lower.contains("code") {
                        continue;
                    }
                }
            }
            return Some(digits_only);
        }
    }
    None
}

/// Format an SMS/RCS body with Unicode-scalar-indexed rich style spans (and optional auto-linked URLs)
/// into safe Pango markup (`GMarkup`) suitable for GNOME Shell and GTK4 `gtk::Label`.
pub fn format_sms_pango_markup(body: &str, spans: &[SmsStyleSpan], allow_links: bool) -> String {
    let chars: Vec<char> = body.chars().collect();
    let len = chars.len();
    if len == 0 {
        return String::new();
    }

    // Build byte-like char-index intervals we can render cleanly without overlapping tags.
    // First collect sanitized spans clamped to [0, len].
    let mut normalized_spans: Vec<SmsStyleSpan> = spans
        .iter()
        .filter_map(|s| {
            let start = s.start.min(len);
            let end = s.end.min(len);
            if start < end {
                Some(SmsStyleSpan {
                    start,
                    end,
                    style: s.style,
                    url: s.url.clone(),
                })
            } else {
                None
            }
        })
        .collect();

    if allow_links {
        let detected = detect_url_char_ranges(&chars);
        for (u_start, u_end, href) in detected {
            let overlaps_link = normalized_spans.iter().any(|s| {
                s.style == SmsStyleKind::Link && !(u_end <= s.start || u_start >= s.end)
            });
            if !overlaps_link {
                normalized_spans.push(SmsStyleSpan {
                    start: u_start,
                    end: u_end,
                    style: SmsStyleKind::Link,
                    url: Some(href),
                });
            }
        }
    }

    if normalized_spans.is_empty() {
        return xml_escape(body);
    }

    // Collect sorted unique boundary indices so nested/overlapping spans split cleanly into
    // well-formed non-overlapping markup segments.
    let mut boundaries = Vec::with_capacity(normalized_spans.len() * 2 + 2);
    boundaries.push(0);
    boundaries.push(len);
    for s in &normalized_spans {
        boundaries.push(s.start);
        boundaries.push(s.end);
    }
    boundaries.sort_unstable();
    boundaries.dedup();

    let mut out = String::with_capacity(body.len() + 32);
    for win in boundaries.windows(2) {
        let seg_start = win[0];
        let seg_end = win[1];
        if seg_start >= seg_end {
            continue;
        }
        let seg_text: String = chars[seg_start..seg_end].iter().collect();
        let escaped = xml_escape(&seg_text);

        let mut bold = false;
        let mut italic = false;
        let mut underline = false;
        let mut strikethrough = false;
        let mut monospace = false;
        let mut link_href: Option<String> = None;

        for s in &normalized_spans {
            if s.start <= seg_start && seg_end <= s.end {
                match s.style {
                    SmsStyleKind::Bold => bold = true,
                    SmsStyleKind::Italic => italic = true,
                    SmsStyleKind::Underline => underline = true,
                    SmsStyleKind::Strikethrough => strikethrough = true,
                    SmsStyleKind::Monospace => monospace = true,
                    SmsStyleKind::Link => {
                        if link_href.is_none() {
                            let raw_url = s
                                .url
                                .as_deref()
                                .filter(|u| !u.trim().is_empty())
                                .unwrap_or(&seg_text);
                            if let Some(safe) = sanitize_href(raw_url) {
                                link_href = Some(safe);
                            }
                        }
                    }
                }
            }
        }

        if let Some(ref href) = link_href {
            out.push_str("<a href=\"");
            out.push_str(&xml_escape(href));
            out.push_str("\">");
        }
        if bold {
            out.push_str("<b>");
        }
        if italic {
            out.push_str("<i>");
        }
        if underline {
            out.push_str("<u>");
        }
        if strikethrough {
            out.push_str("<s>");
        }
        if monospace {
            out.push_str("<tt>");
        }
        out.push_str(&escaped);
        if monospace {
            out.push_str("</tt>");
        }
        if strikethrough {
            out.push_str("</s>");
        }
        if underline {
            out.push_str("</u>");
        }
        if italic {
            out.push_str("</i>");
        }
        if bold {
            out.push_str("</b>");
        }
        if link_href.is_some() {
            out.push_str("</a>");
        }
    }
    out
}

fn sanitize_href(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("https://")
        || lower.starts_with("http://")
        || lower.starts_with("mailto:")
        || lower.starts_with("tel:")
    {
        Some(trimmed.to_string())
    } else if lower.starts_with("www.") {
        Some(format!("https://{trimmed}"))
    } else {
        None
    }
}

fn detect_url_char_ranges(chars: &[char]) -> Vec<(usize, usize, String)> {
    let mut results = Vec::new();
    let len = chars.len();
    let mut i = 0;
    while i < len {
        let starts_url = starts_with_ignore_ascii_case(&chars[i..], "https://")
            || starts_with_ignore_ascii_case(&chars[i..], "http://")
            || (starts_with_ignore_ascii_case(&chars[i..], "www.")
                && (i == 0 || chars[i - 1].is_whitespace() || matches!(chars[i - 1], '(' | '[' | '<')));
        if !starts_url {
            i += 1;
            continue;
        }
        let mut end = i;
        while end < len && !chars[end].is_whitespace() && !matches!(chars[end], '<' | '>' | '"' | '\'') {
            end += 1;
        }
        while end > i && matches!(chars[end - 1], '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']') {
            // Keep ')' if there is a matching '(' inside the URL
            if chars[end - 1] == ')' && chars[i..end - 1].contains(&'(') {
                break;
            }
            end -= 1;
        }
        let display: String = chars[i..end].iter().collect();
        if let Some(href) = sanitize_href(&display) {
            results.push((i, end, href));
        }
        i = end.max(i + 1);
    }
    results
}

fn starts_with_ignore_ascii_case(slice: &[char], prefix: &str) -> bool {
    let mut p_chars = prefix.chars();
    let mut idx = 0;
    while let Some(pc) = p_chars.next() {
        let Some(&sc) = slice.get(idx) else {
            return false;
        };
        if !sc.eq_ignore_ascii_case(&pc) {
            return false;
        }
        idx += 1;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pango_markup_escapes_xml_and_handles_emoji_spans() {
        // "👋 <hi> & bold!"
        // Code-point indices:
        // 0: '👋', 1: ' ', 2: '<', 3: 'h', 4: 'i', 5: '>', 6: ' ', 7: '&', 8: ' ', 9..13: 'bold'
        let body = "👋 <hi> & bold!";
        let spans = vec![
            SmsStyleSpan {
                start: 2,
                end: 6,
                style: SmsStyleKind::Italic,
                url: None,
            },
            SmsStyleSpan {
                start: 9,
                end: 13,
                style: SmsStyleKind::Bold,
                url: None,
            },
            // Overlapping/out-of-bounds span clamped safely
            SmsStyleSpan {
                start: 11,
                end: 999,
                style: SmsStyleKind::Underline,
                url: None,
            },
        ];
        let rendered = format_sms_pango_markup(body, &spans, false);
        assert_eq!(
            rendered,
            "👋 <i>&lt;hi&gt;</i> &amp; <b>bo</b><b><u>ld</u></b><u>!</u>"
        );
    }

    #[test]
    fn pango_markup_linkifies_urls_without_double_wrapping() {
        let body = "Check https://example.com/a(1). and www.example.org!";
        let spans = vec![SmsStyleSpan {
            start: 6,
            end: 30,
            style: SmsStyleKind::Link,
            url: Some("https://example.com/a(1)".into()),
        }];
        let rendered = format_sms_pango_markup(body, &spans, true);
        assert_eq!(
            rendered,
            "Check <a href=\"https://example.com/a(1)\">https://example.com/a(1)</a>. and <a href=\"https://www.example.org\">www.example.org</a>!"
        );
    }

    #[test]
    fn otp_extraction_finds_codes_with_context() {
        assert_eq!(
            extract_otp_code("Your Armada verification code is 482910."),
            Some("482910".into())
        );
        assert_eq!(
            extract_otp_code("Use OTP 123-456 to sign in"),
            Some("123456".into())
        );
        assert_eq!(extract_otp_code("See you at 1430 tomorrow!"), None);
        assert_eq!(extract_otp_code("Call 5551234567 later"), None);
    }

    #[test]
    fn validate_reply_rejects_blank_and_oversized() {
        assert!(validate_sms_reply_text("").is_err());
        assert!(validate_sms_reply_text("   \n\t ").is_err());
        assert!(validate_sms_reply_text("ok").is_ok());
        assert!(validate_sms_reply_text(&"a".repeat(MAX_TEXT_MESSAGE_BYTES + 1)).is_err());
    }
}
