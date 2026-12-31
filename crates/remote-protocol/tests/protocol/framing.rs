use ora_remote_protocol::{
    FrameError, JSON_FRAME_TYPE, MAX_FRAME_LENGTH, encode_frame, read_frame, write_frame,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::io::Cursor;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Consecutive messages keep their boundaries, and the end of the stream between two frames is
/// not an error.
#[test]
fn frames_keep_their_boundaries_until_a_clean_end() -> TestResult {
    let mut stream = Vec::new();
    write_frame(&mut stream, &json!({"first": 1}))?;
    write_frame(&mut stream, &json!(null))?;
    let mut reader = Cursor::new(stream);

    let read = (
        read_frame::<Value>(&mut reader)?,
        read_frame::<Value>(&mut reader)?,
        read_frame::<Value>(&mut reader)?,
    );

    assert_eq!(read, (Some(json!({"first": 1})), Some(Value::Null), None));
    Ok(())
}

/// A stream cut inside a frame, at every possible place, is an error and never a clean end.
#[test]
fn a_stream_cut_inside_a_frame_is_an_error() -> TestResult {
    let frame = encode_frame(&json!([1, 2]))?;
    for length in 1..frame.len() {
        let result = read_frame::<Value>(&mut Cursor::new(&frame[..length]));
        assert!(
            matches!(result, Err(FrameError::Io(_))),
            "{length}: {result:?}"
        );
    }
    Ok(())
}

/// Text that is not a frame, such as the output of a login script, is refused from its header
/// alone, before anything is allocated for it.
#[test]
fn headers_outside_the_contract_are_refused_before_the_payload() {
    let oversized = u32::try_from(MAX_FRAME_LENGTH + 1).unwrap_or(u32::MAX);
    let mut too_long = oversized.to_be_bytes().to_vec();
    too_long.push(JSON_FRAME_TYPE);
    let refusals = [
        too_long,
        vec![0, 0, 0, 0, JSON_FRAME_TYPE],
        b"Welcome to the server".to_vec(),
    ]
    .map(|bytes| read_frame::<Value>(&mut Cursor::new(bytes)))
    .map(|result| matches!(result, Err(FrameError::InvalidLength { .. })));
    let unknown_type = read_frame::<Value>(&mut Cursor::new([0, 0, 0, 2, 9, b'1']));

    assert_eq!(refusals, [true; 3]);
    assert!(matches!(
        unknown_type,
        Err(FrameError::UnsupportedType { frame_type: 9 })
    ));
}

/// A message above the limit is refused by the sender, so no part of it reaches the peer.
#[test]
fn a_message_above_the_limit_sends_nothing() {
    let mut sent = Vec::new();
    let result = write_frame(&mut sent, &"x".repeat(MAX_FRAME_LENGTH));
    assert!(matches!(result, Err(FrameError::InvalidLength { .. })));
    assert_eq!(sent.len(), 0);
}

/// The async side reads what the plain side writes and the other way round.
#[tokio::test]
async fn async_and_plain_framing_are_interchangeable() -> TestResult {
    use ora_remote_protocol::{read_frame_async, write_frame_async};

    let message = json!({"text": "内容"});
    let mut plain = Vec::new();
    write_frame(&mut plain, &message)?;
    let mut asynchronous = Vec::new();
    write_frame_async(&mut asynchronous, &message).await?;
    assert_eq!(plain, asynchronous);

    let mut reader = plain.as_slice();
    assert_eq!(
        (
            read_frame_async::<Value>(&mut reader).await?,
            read_frame_async::<Value>(&mut reader).await?
        ),
        (Some(message), None)
    );
    let cut = read_frame_async::<Value>(&mut &plain[..7]).await;
    assert!(matches!(cut, Err(FrameError::Io(_))), "{cut:?}");
    Ok(())
}
