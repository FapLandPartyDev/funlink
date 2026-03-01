// SPDX-License-Identifier: LGPL-3.0-or-later

use std::{fmt, io};

/// Why a hub refused a request, as sent in the `code` field of an error body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorCode {
    /// `invalid_announce`: the record does not follow the specification.
    InvalidAnnounce,
    /// `forbidden`: the `Host` or `Origin` header, or the sending user, was rejected.
    Forbidden,
    /// `not_found`: unknown path, including unsupported versions.
    NotFound,
    /// `too_large`: the body exceeds 96 KiB.
    TooLarge,
    /// `rate_limited`: announces of one ID less than 200 ms apart, or more than 64 peers.
    RateLimited,
    /// `no_port`: every Funlink port is taken, so a hub cannot start, or every port an OFS
    /// server may bind is taken: its manual port, or 100 ports from the one its id seeds.
    NoPort,
    /// `invalid_argument`: a method got a value it cannot use, such as a travel range whose
    /// minimum is not below its maximum. Raised locally; hubs never send it.
    InvalidArgument,
}

impl ErrorCode {
    /// The code as it appears on the wire, such as `invalid_announce`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidAnnounce => "invalid_announce",
            Self::Forbidden => "forbidden",
            Self::NotFound => "not_found",
            Self::TooLarge => "too_large",
            Self::RateLimited => "rate_limited",
            Self::NoPort => "no_port",
            Self::InvalidArgument => "invalid_argument",
        }
    }

    pub(crate) fn status(self) -> (u16, &'static str) {
        match self {
            Self::InvalidAnnounce => (400, "Bad Request"),
            Self::Forbidden => (403, "Forbidden"),
            Self::NotFound => (404, "Not Found"),
            Self::TooLarge => (413, "Content Too Large"),
            Self::RateLimited => (429, "Too Many Requests"),
            Self::NoPort => (500, "Internal Server Error"),
            Self::InvalidArgument => (400, "Bad Request"),
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An error from this library.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// A Funlink rule was broken.
    Funlink {
        /// The kind of rule.
        code: ErrorCode,
        /// What exactly was wrong, such as `services[0].endpoint must use a loopback host`.
        message: String,
    },
    /// The operating system refused a socket, thread or random number.
    Io(io::Error),
}

impl Error {
    pub(crate) fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::Funlink {
            code,
            message: message.into(),
        }
    }

    /// The Funlink error code, or `None` for I/O errors.
    pub fn code(&self) -> Option<ErrorCode> {
        match self {
            Self::Funlink { code, .. } => Some(*code),
            Self::Io(_) => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Funlink { code, message } => write!(f, "{message} ({code})"),
            Self::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Funlink { .. } => None,
            Self::Io(error) => Some(error),
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}
