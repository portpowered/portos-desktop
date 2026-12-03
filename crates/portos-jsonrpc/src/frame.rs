use tokio::io::{AsyncBufRead, AsyncBufReadExt};

/// Errors reading one newline-delimited frame.
#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("frame exceeds {limit} bytes")]
    TooLarge { limit: usize },
    #[error("frame is not valid UTF-8")]
    InvalidUtf8,
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}

/// Reads one frame (without its trailing `\n` or `\r\n`).
///
/// Returns `Ok(None)` on clean EOF. A partial final line without a newline is
/// still returned as a frame. Never buffers more than `max_bytes` + one read
/// chunk, so an endless line cannot exhaust memory.
pub async fn read_frame<R>(reader: &mut R, max_bytes: usize) -> Result<Option<String>, FrameError>
where
    R: AsyncBufRead + Unpin,
{
    let mut buf: Vec<u8> = Vec::new();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            break;
        }
        if let Some(pos) = available.iter().position(|b| *b == b'\n') {
            if buf.len() + pos > max_bytes {
                return Err(FrameError::TooLarge { limit: max_bytes });
            }
            buf.extend_from_slice(&available[..pos]);
            reader.consume(pos + 1);
            break;
        }
        let len = available.len();
        if buf.len() + len > max_bytes {
            return Err(FrameError::TooLarge { limit: max_bytes });
        }
        buf.extend_from_slice(available);
        reader.consume(len);
    }
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    String::from_utf8(buf).map(Some).map_err(|_| FrameError::InvalidUtf8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::BufReader;

    #[tokio::test]
    async fn reads_lines_and_eof() {
        let data = b"one\r\ntwo\nthree".as_slice();
        let mut r = BufReader::new(data);
        assert_eq!(read_frame(&mut r, 64).await.unwrap().as_deref(), Some("one"));
        assert_eq!(read_frame(&mut r, 64).await.unwrap().as_deref(), Some("two"));
        assert_eq!(read_frame(&mut r, 64).await.unwrap().as_deref(), Some("three"));
        assert!(read_frame(&mut r, 64).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn rejects_oversized_frame() {
        let data = vec![b'a'; 100];
        let mut r = BufReader::with_capacity(8, data.as_slice());
        assert!(matches!(
            read_frame(&mut r, 50).await,
            Err(FrameError::TooLarge { limit: 50 })
        ));
    }

    #[tokio::test]
    async fn rejects_invalid_utf8() {
        let data = b"\xff\xfe\n".as_slice();
        let mut r = BufReader::new(data);
        assert!(matches!(read_frame(&mut r, 64).await, Err(FrameError::InvalidUtf8)));
    }
}
