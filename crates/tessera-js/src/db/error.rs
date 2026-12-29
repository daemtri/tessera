//! Safe database error kinds and messages.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DbErrorKind {
    InvalidType,
    InvalidArgument,
    NotFound,
    NoDefault,
    NotAvailable,
    ReadOnlyWrite,
    ReadOnlyTransaction,
    NestedTransaction,
    TransactionClosed,
    UpdateRequiresWhere,
    DeleteRequiresWhere,
    InvalidConfig,
    ConnectionFailed,
    OperationFailed,
    ConstraintViolation,
    TooManyRequests,
    ResultTooLarge,
    UnsupportedValue,
    OperationInactive,
    Canceled,
}

impl DbErrorKind {
    pub(crate) const fn message(self) -> &'static str {
        match self {
            Self::InvalidType => "unsupported database value",
            Self::InvalidArgument => "invalid database argument",
            Self::NotFound => "database connection not found",
            Self::NoDefault => "default database connection is not configured",
            Self::NotAvailable => "database is only available after load",
            Self::ReadOnlyWrite => "read-only connection does not support write operations",
            Self::ReadOnlyTransaction => "transaction is not supported on read-only connection",
            Self::NestedTransaction => "nested transactions are not supported",
            Self::TransactionClosed => "transaction is no longer active",
            Self::UpdateRequiresWhere => "update requires a where condition",
            Self::DeleteRequiresWhere => "delete requires a where condition",
            Self::InvalidConfig => "invalid database configuration",
            Self::ConnectionFailed => "database connection failed",
            Self::OperationFailed => "database operation failed",
            Self::ConstraintViolation => "database constraint violation",
            Self::TooManyRequests => "too many concurrent database operations",
            Self::ResultTooLarge => "database result exceeds limit",
            Self::UnsupportedValue => "unsupported database value",
            Self::OperationInactive => "database operation is no longer active",
            Self::Canceled => "database operation was cancelled",
        }
    }

    pub(crate) const fn is_type_error(self) -> bool {
        matches!(self, Self::InvalidType)
    }

    /// Stable, secret-free category for structured logs.
    pub(crate) const fn category(self) -> &'static str {
        match self {
            Self::InvalidType | Self::UnsupportedValue => "unsupported_value",
            Self::InvalidArgument => "invalid_argument",
            Self::NotFound => "not_found",
            Self::NoDefault => "no_default",
            Self::NotAvailable => "not_available",
            Self::ReadOnlyWrite | Self::ReadOnlyTransaction => "read_only",
            Self::NestedTransaction => "nested_transaction",
            Self::TransactionClosed => "transaction_closed",
            Self::UpdateRequiresWhere | Self::DeleteRequiresWhere => "where_required",
            Self::InvalidConfig => "invalid_config",
            Self::ConnectionFailed => "connection",
            Self::OperationFailed => "operation",
            Self::ConstraintViolation => "constraint",
            Self::TooManyRequests => "too_many_requests",
            Self::ResultTooLarge => "result_too_large",
            Self::OperationInactive => "inactive",
            Self::Canceled => "canceled",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DbError {
    pub kind: DbErrorKind,
}

impl DbError {
    pub(crate) const fn new(kind: DbErrorKind) -> Self {
        Self { kind }
    }

    pub(crate) const fn message(&self) -> &'static str {
        self.kind.message()
    }

    pub(crate) const fn is_type_error(&self) -> bool {
        self.kind.is_type_error()
    }

    pub(crate) const fn category(&self) -> &'static str {
        self.kind.category()
    }
}

impl From<DbErrorKind> for DbError {
    fn from(kind: DbErrorKind) -> Self {
        Self::new(kind)
    }
}

impl fmt::Display for DbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for DbError {}
