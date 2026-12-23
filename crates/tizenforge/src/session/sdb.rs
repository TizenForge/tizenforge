use crate::error::{Error, Result};
use std::time::{Duration, Instant};
use tizenforge_sdb::{Sdb, SdbStream, SdbStreamEvent};

/// The SDB port on the TV.
pub const SDB_PORT: u16 = 26101;

/// Opens an SDB connection to the TV without taking the host lock.
pub fn connect(host: &str, timeout: Duration) -> Result<Sdb> {
    Sdb::connect_to_unlocked((host, SDB_PORT), timeout).map_err(|error| Error::link(host, error))
}

/// Closes an SDB connection and ignores the close error.
pub fn close(sdb: Sdb) {
    let _ = sdb.close();
}

/// Opens a named SDB service stream.
pub fn open_stream(host: &str, sdb: &Sdb, service: &str) -> Result<SdbStream> {
    sdb.open_stream(service).map_err(|error| Error::link(host, error))
}

/// Pushes data to a TV path with a mode over `sync:`.
pub fn sync_push(host: &str, sdb: &Sdb, data: &[u8], remote: &str, mode: u32) -> Result<()> {
    sdb.sync_push(data, remote, mode).map_err(|error| Error::link(host, error))
}

/// Reads a named SDB service until it closes or the deadline passes.
pub fn read_service(host: &str, sdb: &Sdb, service: &str, deadline: Instant) -> Result<String> {
    let stream = open_stream(host, sdb, service)?;
    let mut output = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(Error::link(host, "SDB total deadline exceeded"));
        }
        match stream.next_event(remaining) {
            Ok(Some(SdbStreamEvent::Data(data))) => output.extend_from_slice(&data),
            Ok(Some(SdbStreamEvent::Closed)) => break,
            Ok(None) => return Err(Error::link(host, "SDB total deadline exceeded")),
            Err(error) => return Err(Error::link(host, error)),
        }
    }
    Ok(String::from_utf8_lossy(&output).into_owned())
}

/// Buffered reads and writes for one SDB stream with a deadline.
pub struct StreamIo<'a> {
    stream: &'a SdbStream,
    host: &'a str,
    buffer: Vec<u8>,
    deadline: Instant,
}

impl<'a> StreamIo<'a> {
    /// Creates stream I/O for one SDB stream and deadline.
    pub fn new(stream: &'a SdbStream, host: &'a str, deadline: Instant) -> Self {
        StreamIo { stream, host, buffer: Vec::new(), deadline }
    }

    /// Writes all bytes to the stream.
    pub fn write_all(&self, data: &[u8]) -> Result<()> {
        self.stream.write(data).map_err(|error| Error::link(self.host, error))
    }

    /// Reads one line, without its newline, up to `limit` bytes.
    pub fn read_line(&mut self, limit: usize) -> Result<String> {
        loop {
            if let Some(position) = self.buffer.iter().position(|byte| *byte == b'\n') {
                let mut line: Vec<u8> = self.buffer.drain(..=position).collect();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Ok(String::from_utf8_lossy(&line).into_owned());
            }
            if self.buffer.len() > limit {
                return Err(Error::link(self.host, "SDB line is too long"));
            }
            let remaining = self.deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(Error::link(self.host, "SDB total deadline exceeded"));
            }
            match self.stream.next_event(remaining) {
                Ok(Some(SdbStreamEvent::Data(data))) => self.buffer.extend_from_slice(&data),
                Ok(Some(SdbStreamEvent::Closed)) => {
                    return Err(Error::link(self.host, "Stream ended before the complete line"));
                }
                Ok(None) => return Err(Error::link(self.host, "SDB total deadline exceeded")),
                Err(error) => return Err(Error::link(self.host, error)),
            }
        }
    }

    /// Reads exactly `count` bytes from the stream before the deadline.
    pub fn read_exact(&mut self, count: usize) -> Result<Vec<u8>> {
        if count == 0 {
            return Ok(Vec::new());
        }
        while self.buffer.len() < count {
            let remaining = self.deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(Error::link(self.host, "SDB total deadline exceeded"));
            }
            match self.stream.next_event(remaining) {
                Ok(Some(SdbStreamEvent::Data(data))) => self.buffer.extend_from_slice(&data),
                Ok(Some(SdbStreamEvent::Closed)) => {
                    return Err(Error::link(self.host, "Stream ended before complete reply"));
                }
                Ok(None) => return Err(Error::link(self.host, "SDB total deadline exceeded")),
                Err(error) => return Err(Error::link(self.host, error)),
            }
        }
        let rest = self.buffer.split_off(count);
        Ok(std::mem::replace(&mut self.buffer, rest))
    }
}
