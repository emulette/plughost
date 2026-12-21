//! IPC corpus and fragmentation oracle, using the real framed reader and response decoder.
#![expect(
    clippy::unwrap_used,
    reason = "a fuzz oracle panics on a broken invariant, which the fuzzer reports"
)]
use super::{MessageReader, Response, encode_message};
use std::io::{self, Read};

type Decoded = Vec<Result<Vec<u8>, io::ErrorKind>>;

struct Chunks<'a> {
    bytes: &'a [u8],
    limit: usize,
}
impl Read for Chunks<'_> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        let count = self.bytes.len().min(output.len()).min(self.limit);
        output[..count].copy_from_slice(&self.bytes[..count]);
        self.bytes = &self.bytes[count..];
        Ok(count)
    }
}

fn decode(bytes: &[u8], limit: usize) -> Decoded {
    let mut reader = MessageReader::new(Chunks { bytes, limit });
    let mut messages = Vec::new();
    loop {
        match reader.read::<Response>() {
            Ok(message) => {
                let mut encoded = Vec::new();
                encode_message(&mut encoded, &message).unwrap();
                messages.push(Ok(encoded));
            }
            Err(error) => {
                messages.push(Err(error.kind()));
                return messages;
            }
        }
    }
}

/// Fragmentation and read-ahead must preserve messages and the terminal error.
pub fn framing(bytes: &[u8]) {
    let small = if bytes.len() < 256 { 1 } else { 31 };
    assert_eq!(decode(bytes, small), decode(bytes, 4096));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The framing's unit tests check which frames are refused and why; the seeds are run
    /// through the oracle, and the valid one still decodes to its messages.
    #[test]
    fn corpus_framing_retains_messages_whatever_the_reads() {
        let valid = include_bytes!("corpus/framing/two-done");
        // Independently encoded protocol enum tag 14, twice, each in a one-byte frame.
        assert_eq!(
            decode(valid, 1),
            [
                Ok(vec![1, 0, 0, 0, 14]),
                Ok(vec![1, 0, 0, 0, 14]),
                Err(io::ErrorKind::UnexpectedEof)
            ]
        );
        for bytes in [
            &valid[..],
            include_bytes!("corpus/framing/truncated-prefix"),
            include_bytes!("corpus/framing/truncated-body"),
            include_bytes!("corpus/framing/oversized"),
            include_bytes!("corpus/framing/invalid-tag"),
            include_bytes!("corpus/framing/trailing-body"),
        ] {
            framing(bytes);
        }
    }
}
