use std::future::Future;

/// One logged entry.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Entry {
    pub id: i64,
    pub body: String,
    pub claimed_by: Option<String>,
}

/// Storage errors.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The database stayed busy through every retry.
    Busy { attempts: u32 },
    /// Any other backend failure.
    Backend(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Busy { attempts } => write!(f, "database busy after {attempts} attempts"),
            Error::Backend(msg) => write!(f, "storage error: {msg}"),
        }
    }
}

impl std::error::Error for Error {}

/// The operations every backend provides.
pub trait Store {
    /// Appends an entry and returns its id.
    fn insert(&self, body: &str) -> impl Future<Output = Result<i64, Error>> + Send;
    /// Hands the oldest unclaimed entry to `worker`, if there is one.
    fn claim(&self, worker: &str) -> impl Future<Output = Result<Option<Entry>, Error>> + Send;
    /// Entries whose body contains `text`, oldest first.
    fn search(&self, text: &str) -> impl Future<Output = Result<Vec<Entry>, Error>> + Send;
}
