//! The framing both ends of the askpass channel share.
//!
//! Every message carries its length, because a Windows named pipe cannot signal the end of a
//! request by closing only one direction.

/// Names the channel in the environment `ssh` passes on to the askpass program.
pub const ADDRESS_VARIABLE: &str = "ORA_ASKPASS_ADDRESS";
/// Carries the token that ties a question to one login attempt.
pub const TOKEN_VARIABLE: &str = "ORA_ASKPASS_TOKEN";
/// The argument that makes the program exit successfully without contacting anything, as long as
/// neither variable above is set: with them it is a question that happens to read like this.
pub const SELF_TEST_ARGUMENT: &str = "--ora-self-test";
/// Prompts and answers are short; a longer length prefix is not one of ours.
pub const MAX_MESSAGE_BYTES: usize = 16 * 1024;

/// One question as the askpass program received it from `ssh`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub token: String,
    pub prompt: String,
}

/// Prefixes `body` with its length.
pub fn frame(body: &[u8]) -> Vec<u8> {
    let length = u32::try_from(body.len()).unwrap_or(u32::MAX);
    [&length.to_be_bytes(), body].concat()
}

/// Encodes a question, length prefix included.
pub fn encode_request(token: &str, prompt: &str) -> Vec<u8> {
    let mut end = prompt
        .len()
        .min(MAX_MESSAGE_BYTES - token.len().min(1024) - 1);
    while !prompt.is_char_boundary(end) {
        end -= 1;
    }
    frame(format!("{token}\n{}", &prompt[..end]).as_bytes())
}

/// Decodes the body of a question.
pub fn decode_request(body: &[u8]) -> Option<Request> {
    let text = std::str::from_utf8(body).ok()?;
    let (token, prompt) = text.split_once('\n')?;
    Some(Request {
        token: token.to_owned(),
        prompt: prompt.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::{MAX_MESSAGE_BYTES, Request, decode_request, encode_request};

    /// Prompts keep their line breaks, and an oversized one is cut without breaking a character.
    #[test]
    fn round_trips_multi_line_prompts() {
        let encoded = encode_request("token", "第一行\nyes/no? ");
        assert_eq!(
            decode_request(&encoded[4..]),
            Some(Request {
                token: "token".to_owned(),
                prompt: "第一行\nyes/no? ".to_owned(),
            })
        );
        let long = encode_request("token", &"密".repeat(MAX_MESSAGE_BYTES));
        assert!(long.len() - 4 <= MAX_MESSAGE_BYTES);
        assert!(decode_request(&long[4..]).is_some());
        assert_eq!(decode_request(b"no separator"), None);
    }
}
