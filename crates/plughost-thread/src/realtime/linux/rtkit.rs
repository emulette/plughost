//! A client of rtkit, the system service through which a desktop session's processes take
//! realtime scheduling without `RLIMIT_RTPRIO`. It speaks as much of the D-Bus wire protocol as
//! its calls need: external authentication on the system bus socket, then method calls in
//! little-endian messages, each waited on for its reply.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

/// The system bus when `DBUS_SYSTEM_BUS_ADDRESS` names none, as the D-Bus specification sets.
const DEFAULT_BUS: &str = "/var/run/dbus/system_bus_socket";
/// The bus and rtkit answer at once; one that has not answered by then is taken as absent, so a
/// worker that cannot be promoted starts at its default priority without waiting further.
const TIMEOUT: Duration = Duration::from_secs(1);
/// The longest authentication line read. The bus's `OK` line carries a 32-digit GUID.
const MAX_LINE_BYTES: usize = 256;
/// The largest message read. The replies waited for hold tens of bytes, and the bus's signals
/// before them a few hundred.
const MAX_MESSAGE_BYTES: usize = 64 * 1024;

const SERVICE: &str = "org.freedesktop.RealtimeKit1";
const OBJECT: &str = "/org/freedesktop/RealtimeKit1";

const METHOD_CALL: u8 = 1;
const METHOD_RETURN: u8 = 2;
const ERROR: u8 = 3;
const FIELD_PATH: u8 = 1;
const FIELD_INTERFACE: u8 = 2;
const FIELD_MEMBER: u8 = 3;
const FIELD_REPLY_SERIAL: u8 = 5;
const FIELD_DESTINATION: u8 = 6;
const FIELD_SIGNATURE: u8 = 8;

/// A connection to the system bus, authenticated and introduced to it.
pub(super) struct Rtkit {
    stream: UnixStream,
    serial: u32,
}

impl Rtkit {
    pub(super) fn connect() -> io::Result<Rtkit> {
        let address = std::env::var("DBUS_SYSTEM_BUS_ADDRESS").ok();
        let mut stream = UnixStream::connect(bus_path(address.as_deref()))?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        let uid = rustix::process::getuid().as_raw().to_string();
        let uid: String = uid.bytes().map(|byte| format!("{byte:02x}")).collect();
        stream.write_all(format!("\0AUTH EXTERNAL {uid}\r\n").as_bytes())?;
        if !read_line(&mut stream)?.starts_with(b"OK ") {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        stream.write_all(b"BEGIN\r\n")?;
        let mut rtkit = Rtkit { stream, serial: 0 };
        rtkit.call(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "Hello",
            "",
            &[],
        )?;
        Ok(rtkit)
    }

    /// The highest realtime priority rtkit grants.
    pub(super) fn max_priority(&mut self) -> io::Result<i64> {
        self.property("MaxRealtimePriority")
    }

    /// The most CPU time, in microseconds, that rtkit lets a realtime thread of the caller take
    /// without blocking: its `RLIMIT_RTTIME`, soft and hard, must not be higher.
    pub(super) fn max_realtime_time(&mut self) -> io::Result<i64> {
        self.property("RTTimeUSecMax")
    }

    /// Asks for `thread` of `process` to run at realtime `priority`.
    pub(super) fn make_realtime(
        &mut self,
        process: u64,
        thread: u64,
        priority: u32,
    ) -> io::Result<()> {
        let mut body = Writer::default();
        body.u64(process);
        body.u64(thread);
        body.u32(priority);
        self.call(
            SERVICE,
            OBJECT,
            SERVICE,
            "MakeThreadRealtimeWithPID",
            "ttu",
            &body.bytes,
        )
        .map(drop)
    }

    fn property(&mut self, name: &str) -> io::Result<i64> {
        let mut body = Writer::default();
        body.string(SERVICE);
        body.string(name);
        let reply = self.call(
            SERVICE,
            OBJECT,
            "org.freedesktop.DBus.Properties",
            "Get",
            "ss",
            &body.bytes,
        )?;
        variant_integer(&reply)
    }

    /// Sends a method call and returns its reply's body.
    fn call(
        &mut self,
        destination: &str,
        path: &str,
        interface: &str,
        member: &str,
        signature: &str,
        body: &[u8],
    ) -> io::Result<Vec<u8>> {
        self.serial = self.serial.wrapping_add(1).max(1);
        let message = method_call(
            self.serial,
            &[
                (FIELD_PATH, b'o', path),
                (FIELD_DESTINATION, b's', destination),
                (FIELD_INTERFACE, b's', interface),
                (FIELD_MEMBER, b's', member),
                (FIELD_SIGNATURE, b'g', signature),
            ],
            body,
        )?;
        self.stream.write_all(&message)?;
        reply(&mut self.stream, self.serial)
    }
}

/// The socket path of a `unix:path=` bus address, or of the default system bus.
fn bus_path(address: Option<&str>) -> &str {
    address
        .and_then(|address| address.strip_prefix("unix:path="))
        .map(|path| path.split(',').next().unwrap_or(path))
        .unwrap_or(DEFAULT_BUS)
}

/// One authentication line, without its `\r\n`.
fn read_line(stream: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    let mut byte = [0];
    while !line.ends_with(b"\r\n") {
        if line.len() == MAX_LINE_BYTES {
            return Err(io::ErrorKind::InvalidData.into());
        }
        stream.read_exact(&mut byte)?;
        line.push(byte[0]);
    }
    line.truncate(line.len() - 2);
    Ok(line)
}

/// A method call's message. A field whose value is empty is left out.
fn method_call(serial: u32, fields: &[(u8, u8, &str)], body: &[u8]) -> io::Result<Vec<u8>> {
    let too_long = || io::Error::from(io::ErrorKind::InvalidInput);
    let mut message = Writer::default();
    message.bytes(&[b'l', METHOD_CALL, 0, 1]);
    message.u32(u32::try_from(body.len()).map_err(|_| too_long())?);
    message.u32(serial);
    let length_at = message.bytes.len();
    message.u32(0);
    message.align(8);
    let start = message.bytes.len();
    for &(code, kind, value) in fields.iter().filter(|(_, _, value)| !value.is_empty()) {
        message.align(8);
        message.bytes(&[code, 1, kind, 0]);
        if kind == b'g' {
            message.bytes(&[u8::try_from(value.len()).map_err(|_| too_long())?]);
            message.bytes(value.as_bytes());
            message.bytes(&[0]);
        } else {
            message.string(value);
        }
    }
    let length = u32::try_from(message.bytes.len() - start).map_err(|_| too_long())?;
    message.bytes[length_at..length_at + 4].copy_from_slice(&length.to_le_bytes());
    message.align(8);
    message.bytes(body);
    Ok(message.bytes)
}

/// Reads messages until the reply to `serial`, and returns its body. Messages in between, such as
/// the bus's signals, are skipped.
fn reply(stream: &mut impl Read, serial: u32) -> io::Result<Vec<u8>> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    loop {
        let mut fixed = [0; 16];
        stream.read_exact(&mut fixed)?;
        if fixed[0] != b'l' {
            return Err(invalid());
        }
        let word = |at: usize| {
            u32::from_le_bytes([fixed[at], fixed[at + 1], fixed[at + 2], fixed[at + 3]])
        };
        let body_length = word(4) as usize;
        let fields_length = word(12) as usize;
        let body_at = fields_length
            .checked_add(fixed.len())
            .map(|end| end.next_multiple_of(8))
            .filter(|&end| end <= MAX_MESSAGE_BYTES)
            .ok_or_else(invalid)?;
        let total = body_at
            .checked_add(body_length)
            .filter(|&total| total <= MAX_MESSAGE_BYTES)
            .ok_or_else(invalid)?;
        let mut rest = vec![0; total - fixed.len()];
        stream.read_exact(&mut rest)?;
        let fields = rest.get(..fields_length).ok_or_else(invalid)?;
        if reply_serial(fields)? != Some(serial) {
            continue;
        }
        let body = rest.split_off(body_at - fixed.len());
        return match fixed[1] {
            METHOD_RETURN => Ok(body),
            ERROR => Err(io::ErrorKind::PermissionDenied.into()),
            _ => Err(invalid()),
        };
    }
}

/// The reply serial among a message's header fields, which start 8-aligned.
fn reply_serial(fields: &[u8]) -> io::Result<Option<u32>> {
    let mut reader = Reader {
        bytes: fields,
        at: 0,
    };
    let mut serial = None;
    while reader.at < fields.len() {
        reader.align(8);
        let code = reader.u8()?;
        let signature = reader.signature()?;
        match signature {
            b"u" => {
                let value = reader.u32()?;
                if code == FIELD_REPLY_SERIAL {
                    serial = Some(value);
                }
            }
            b"s" | b"o" => {
                reader.string()?;
            }
            b"g" => {
                reader.signature()?;
            }
            _ => return Err(io::ErrorKind::InvalidData.into()),
        }
    }
    Ok(serial)
}

/// The integer in a body that is one variant, as a property's value is.
fn variant_integer(body: &[u8]) -> io::Result<i64> {
    let mut reader = Reader { bytes: body, at: 0 };
    match reader.signature()? {
        b"i" => reader.u32().map(|value| i64::from(value as i32)),
        b"u" => reader.u32().map(i64::from),
        b"x" => reader.u64().map(|value| value as i64),
        b"t" => reader
            .u64()
            .and_then(|value| i64::try_from(value).map_err(|_| io::ErrorKind::InvalidData.into())),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

/// Little-endian marshalling, aligned from the start of what it writes.
#[derive(Default)]
struct Writer {
    bytes: Vec<u8>,
}

impl Writer {
    fn align(&mut self, alignment: usize) {
        let length = self.bytes.len().next_multiple_of(alignment);
        self.bytes.resize(length, 0);
    }

    fn bytes(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    fn u32(&mut self, value: u32) {
        self.align(4);
        self.bytes(&value.to_le_bytes());
    }

    fn u64(&mut self, value: u64) {
        self.align(8);
        self.bytes(&value.to_le_bytes());
    }

    /// A string or object path. The names written are short constants.
    fn string(&mut self, value: &str) {
        self.u32(value.len() as u32);
        self.bytes(value.as_bytes());
        self.bytes(&[0]);
    }
}

/// Little-endian unmarshalling, aligned from the start of `bytes`.
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn align(&mut self, alignment: usize) {
        self.at = self.at.next_multiple_of(alignment);
    }

    fn take(&mut self, length: usize) -> io::Result<&'a [u8]> {
        let end = self.at.checked_add(length);
        let bytes = end
            .and_then(|end| self.bytes.get(self.at..end))
            .ok_or(io::ErrorKind::InvalidData)?;
        self.at += length;
        Ok(bytes)
    }

    fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> io::Result<u32> {
        self.align(4);
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn u64(&mut self) -> io::Result<u64> {
        self.align(8);
        let mut value = [0; 8];
        value.copy_from_slice(self.take(8)?);
        Ok(u64::from_le_bytes(value))
    }

    fn string(&mut self) -> io::Result<&'a [u8]> {
        let length = self.u32()? as usize;
        let value = self.take(length)?;
        self.take(1)?;
        Ok(value)
    }

    fn signature(&mut self) -> io::Result<&'a [u8]> {
        let length = usize::from(self.u8()?);
        let value = self.take(length)?;
        self.take(1)?;
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Messages the system bus sent to busctl, read from strace: the bus's reply to Hello, its
    // NameAcquired signal, then rtkit's replies to the second call.
    const HELLO_REPLY: &str = "6c0201010b000000010000003d00000006017300060000003a312e32343900000501750001000000080167000173000007017300140000006f72672e667265656465736b746f702e4442757300000000060000003a312e32343900";
    const NAME_ACQUIRED: &str = "6c0401010b000000020000008d00000001016f00150000002f6f72672f667265656465736b746f702f4442757300000002017300140000006f72672e667265656465736b746f702e4442757300000000030173000c0000004e616d6541637175697265640000000006017300060000003a312e3234390000080167000173000007017300140000006f72672e667265656465736b746f702e4442757300000000060000003a312e32343900";
    /// `MaxRealtimePriority`, an `i` variant of 20.
    const PRIORITY_REPLY: &str = "6c020101080000005c0100002e00000006017300060000003a312e32343900000501750002000000080167000176000007017300050000003a312e33360000000169000014000000";
    /// `MakeThreadRealtimeWithPID` at a priority above rtkit's highest: AccessDenied.
    const REFUSAL: &str = "6c0301011c0000005f0100005e00000006017300060000003a312e323530000004017300270000006f72672e667265656465736b746f702e444275732e4572726f722e41636365737344656e696564000501750002000000080167000173000007017300050000003a312e3336000000170000004f7065726174696f6e206e6f74207065726d697474656400";

    fn messages(hex: &[&str]) -> Vec<u8> {
        let hex = hex.concat();
        (0..hex.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn a_reply_is_found_past_the_bus_signals_and_holds_the_property() {
        let stream = messages(&[HELLO_REPLY, NAME_ACQUIRED, PRIORITY_REPLY]);
        let mut stream = stream.as_slice();
        reply(&mut stream, 1).unwrap();
        let priority = variant_integer(&reply(&mut stream, 2).unwrap()).unwrap();
        assert_eq!(priority, 20);
        assert!(stream.is_empty());
    }

    #[test]
    fn a_refused_call_is_an_error() {
        let stream = messages(&[NAME_ACQUIRED, REFUSAL]);
        let error = reply(&mut stream.as_slice(), 2).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn a_message_over_the_limit_is_not_read() {
        let mut header = messages(&[PRIORITY_REPLY]);
        header[4..8].copy_from_slice(&(MAX_MESSAGE_BYTES as u32).to_le_bytes());
        let error = reply(&mut header.as_slice(), 2).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn the_bus_is_the_socket_its_address_names_or_the_default() {
        assert_eq!(bus_path(Some("unix:path=/run/bus,guid=0123")), "/run/bus");
        assert_eq!(bus_path(Some("tcp:host=localhost")), DEFAULT_BUS);
        assert_eq!(bus_path(None), DEFAULT_BUS);
    }
}
