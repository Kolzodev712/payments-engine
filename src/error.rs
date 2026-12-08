use std::fmt;
use std::path::PathBuf;

/// Failures that stop processing. Ignored partner transactions are not errors.
#[derive(Debug)]
pub(crate) enum Error {
    Usage(String),
    Open {
        path: PathBuf,
        source: std::io::Error,
    },
    Io(std::io::Error),
    Csv {
        line: Option<u64>,
        source: csv::Error,
    },
    Input(InputError),
    Processing(ProcessingError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InputError {
    pub line: u64,
    pub kind: InputKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InputKind {
    Header,
    MissingField { field: &'static str },
    UnexpectedField,
    UnknownType { value: String },
    Amount { value: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProcessingError {
    InvalidAmount { tx: u32 },
    DuplicateDeposit { tx: u32 },
    Arithmetic { client: u16, tx: u32 },
    BalanceLimit { client: u16, tx: u32 },
    BrokenInvariant { client: u16, tx: u32 },
    AccountTotal { client: u16 },
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Usage(message) => formatter.write_str(message),
            Error::Open { path, source } => {
                write!(formatter, "failed to open {}: {source}", path.display())
            }
            Error::Io(source) => {
                write!(formatter, "failed to read input or write output: {source}")
            }
            Error::Csv {
                line: Some(line),
                source,
            } => write!(formatter, "invalid csv on line {line}: {source}"),
            Error::Csv { line: None, source } => write!(formatter, "invalid csv: {source}"),
            Error::Input(error) => write!(formatter, "{error}"),
            Error::Processing(error) => write!(formatter, "{error}"),
        }
    }
}

impl fmt::Display for InputError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let line = self.line;
        match &self.kind {
            InputKind::Header => {
                formatter.write_str("invalid header: expected columns type, client, tx, amount")
            }
            InputKind::MissingField { field } => {
                write!(formatter, "line {line}: missing {field}")
            }
            InputKind::UnexpectedField => {
                write!(formatter, "line {line}: unexpected extra field")
            }
            InputKind::UnknownType { value } => {
                write!(formatter, "line {line}: unknown transaction type {value}")
            }
            InputKind::Amount { value } => {
                write!(formatter, "line {line}: invalid amount {value}")
            }
        }
    }
}

impl fmt::Display for ProcessingError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProcessingError::InvalidAmount { tx } => {
                write!(
                    formatter,
                    "transaction {tx}: amount exceeds the supported precision or magnitude"
                )
            }
            ProcessingError::DuplicateDeposit { tx } => {
                write!(formatter, "transaction {tx}: duplicate deposit id")
            }
            ProcessingError::Arithmetic { client, tx } => {
                write!(
                    formatter,
                    "client {client} transaction {tx}: arithmetic overflow"
                )
            }
            ProcessingError::BalanceLimit { client, tx } => {
                write!(
                    formatter,
                    "client {client} transaction {tx}: balance exceeds the supported magnitude"
                )
            }
            ProcessingError::BrokenInvariant { client, tx } => {
                write!(
                    formatter,
                    "client {client} transaction {tx}: account invariant violated"
                )
            }
            ProcessingError::AccountTotal { client } => {
                write!(
                    formatter,
                    "client {client}: account total could not be derived"
                )
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Open { source, .. } | Error::Io(source) => Some(source),
            Error::Csv { source, .. } => Some(source),
            Error::Input(error) => Some(error),
            Error::Processing(error) => Some(error),
            Error::Usage(_) => None,
        }
    }
}

impl std::error::Error for InputError {}

impl std::error::Error for ProcessingError {}

impl From<std::io::Error> for Error {
    fn from(source: std::io::Error) -> Self {
        Error::Io(source)
    }
}

impl From<csv::Error> for Error {
    fn from(source: csv::Error) -> Self {
        Error::Csv { line: None, source }
    }
}

impl From<ProcessingError> for Error {
    fn from(source: ProcessingError) -> Self {
        Error::Processing(source)
    }
}

pub(crate) fn input(line: u64, kind: InputKind) -> Error {
    Error::Input(InputError { line, kind })
}
