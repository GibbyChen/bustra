use std::{
    fs::File,
    io::{self, BufRead, BufReader, BufWriter, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::CanFrame;

pub const LOG_SCHEMA_VERSION: &str = "1.0";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionHeader {
    pub schema_version: String,
    pub created_timestamp_ns: i64,
    pub application_version: String,
    #[serde(default)]
    pub channels: Vec<String>,
    #[serde(default)]
    pub dbc_files: Vec<String>,
}

impl SessionHeader {
    #[must_use]
    pub fn new(
        created_timestamp_ns: i64,
        application_version: impl Into<String>,
        channels: Vec<String>,
        dbc_files: Vec<String>,
    ) -> Self {
        Self {
            schema_version: LOG_SCHEMA_VERSION.to_owned(),
            created_timestamp_ns,
            application_version: application_version.into(),
            channels,
            dbc_files,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub frames: u64,
    pub duration_ns: u64,
    pub dropped_events: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "record", rename_all = "snake_case")]
pub enum LogRecord {
    Header(SessionHeader),
    Frame(CanFrame),
    Summary(SessionSummary),
}

pub type FileLogWriter = LogWriter<BufWriter<File>>;

/// Streaming JSONL v1 writer.
pub struct LogWriter<W: Write> {
    writer: W,
    frame_count: u64,
    first_timestamp_ns: Option<i64>,
    last_offset_ns: u64,
}

impl FileLogWriter {
    pub fn create(path: impl AsRef<Path>, header: SessionHeader) -> Result<Self, LogError> {
        let path = path.as_ref();
        let file = File::create(path).map_err(|source| LogError::Open {
            path: path.to_path_buf(),
            source,
        })?;
        Self::new(BufWriter::new(file), header)
    }
}

impl<W: Write> LogWriter<W> {
    pub fn new(writer: W, header: SessionHeader) -> Result<Self, LogError> {
        validate_schema(&header.schema_version)?;
        let mut result = Self {
            writer,
            frame_count: 0,
            first_timestamp_ns: None,
            last_offset_ns: 0,
        };
        result.write_record(&LogRecord::Header(header))?;
        Ok(result)
    }

    pub fn write_frame(&mut self, frame: &CanFrame) -> Result<(), LogError> {
        let first = *self.first_timestamp_ns.get_or_insert(frame.timestamp_ns);
        let mut frame = frame.clone();
        let offset = frame.monotonic_offset_ns.unwrap_or_else(|| {
            frame
                .timestamp_ns
                .checked_sub(first)
                .and_then(|value| u64::try_from(value).ok())
                .unwrap_or(self.last_offset_ns)
        });
        frame.monotonic_offset_ns = Some(offset);
        self.last_offset_ns = self.last_offset_ns.max(offset);
        self.write_record(&LogRecord::Frame(frame))?;
        self.frame_count += 1;
        Ok(())
    }

    pub fn finish(mut self, dropped_events: u64) -> Result<(W, SessionSummary), LogError> {
        let summary = SessionSummary {
            frames: self.frame_count,
            duration_ns: self.last_offset_ns,
            dropped_events,
        };
        self.write_record(&LogRecord::Summary(summary.clone()))?;
        self.writer.flush().map_err(LogError::Io)?;
        Ok((self.writer, summary))
    }

    fn write_record(&mut self, record: &LogRecord) -> Result<(), LogError> {
        serde_json::to_writer(&mut self.writer, record).map_err(LogError::Json)?;
        self.writer.write_all(b"\n").map_err(LogError::Io)
    }
}

/// Streaming JSONL reader. Unknown JSON fields are ignored by Serde.
pub struct LogReader<R: BufRead> {
    reader: R,
    line: usize,
    saw_header: bool,
    finished: bool,
}

impl LogReader<BufReader<File>> {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, LogError> {
        let path = path.as_ref();
        let file = File::open(path).map_err(|source| LogError::Open {
            path: path.to_path_buf(),
            source,
        })?;
        Ok(Self::new(BufReader::new(file)))
    }
}

impl<R: BufRead> LogReader<R> {
    #[must_use]
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            line: 0,
            saw_header: false,
            finished: false,
        }
    }
}

impl<R: BufRead> Iterator for LogReader<R> {
    type Item = Result<LogRecord, LogError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }
        loop {
            let mut input = String::new();
            match self.reader.read_line(&mut input) {
                Ok(0) => {
                    self.finished = true;
                    if self.saw_header {
                        return None;
                    }
                    return Some(Err(LogError::MissingHeader));
                }
                Ok(_) => self.line += 1,
                Err(error) => {
                    self.finished = true;
                    return Some(Err(LogError::Io(error)));
                }
            }
            if input.trim().is_empty() {
                continue;
            }
            let record: LogRecord = match serde_json::from_str(&input) {
                Ok(record) => record,
                Err(source) => {
                    self.finished = true;
                    return Some(Err(LogError::InvalidLine {
                        line: self.line,
                        source,
                    }));
                }
            };
            if !self.saw_header {
                let LogRecord::Header(header) = &record else {
                    self.finished = true;
                    return Some(Err(LogError::MissingHeader));
                };
                if let Err(error) = validate_schema(&header.schema_version) {
                    self.finished = true;
                    return Some(Err(error));
                }
                self.saw_header = true;
            } else if matches!(record, LogRecord::Header(_)) {
                self.finished = true;
                return Some(Err(LogError::DuplicateHeader { line: self.line }));
            }
            return Some(Ok(record));
        }
    }
}

fn validate_schema(version: &str) -> Result<(), LogError> {
    if version.split('.').next() == Some("1") {
        Ok(())
    } else {
        Err(LogError::UnsupportedSchema(version.to_owned()))
    }
}

#[derive(Debug, Error)]
pub enum LogError {
    #[error("failed to open log `{}`: {source}", path.display())]
    Open {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("log I/O failed: {0}")]
    Io(io::Error),
    #[error("failed to encode log JSON: {0}")]
    Json(serde_json::Error),
    #[error("invalid log JSON on line {line}: {source}")]
    InvalidLine {
        line: usize,
        #[source]
        source: serde_json::Error,
    },
    #[error("log does not start with a session header")]
    MissingHeader,
    #[error("unsupported log schema `{0}`; supported major version is 1")]
    UnsupportedSchema(String),
    #[error("duplicate session header on log line {line}")]
    DuplicateHeader { line: usize },
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use crate::{CanId, Direction};

    use super::*;

    fn frame(timestamp_ns: i64) -> CanFrame {
        CanFrame::data(
            timestamp_ns,
            "vcan0",
            Direction::Rx,
            CanId::Standard(0x123),
            vec![1, 2],
            false,
        )
        .unwrap()
    }

    #[test]
    fn round_trips_a_session_and_adds_relative_time() {
        let header = SessionHeader::new(1_000, "test", vec!["vcan0".to_owned()], Vec::new());
        let mut writer = LogWriter::new(Vec::new(), header.clone()).unwrap();
        writer.write_frame(&frame(1_000)).unwrap();
        writer.write_frame(&frame(1_250)).unwrap();
        let (bytes, summary) = writer.finish(3).unwrap();

        assert_eq!(summary.frames, 2);
        assert_eq!(summary.duration_ns, 250);
        let records = LogReader::new(Cursor::new(bytes))
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(records[0], LogRecord::Header(header));
        let LogRecord::Frame(frame) = &records[2] else {
            panic!("expected frame");
        };
        assert_eq!(frame.monotonic_offset_ns, Some(250));
        assert_eq!(records[3], LogRecord::Summary(summary));
    }

    #[test]
    fn rejects_truncated_json_and_unknown_schema() {
        let broken = b"{\"type\":\"header\"\n";
        assert!(matches!(
            LogReader::new(Cursor::new(broken)).next(),
            Some(Err(LogError::InvalidLine { line: 1, .. }))
        ));

        let header = LogRecord::Header(SessionHeader {
            schema_version: "2.0".to_owned(),
            created_timestamp_ns: 0,
            application_version: "test".to_owned(),
            channels: Vec::new(),
            dbc_files: Vec::new(),
        });
        let input = format!("{}\n", serde_json::to_string(&header).unwrap());
        assert!(matches!(
            LogReader::new(Cursor::new(input)).next(),
            Some(Err(LogError::UnsupportedSchema(version))) if version == "2.0"
        ));
    }
}
