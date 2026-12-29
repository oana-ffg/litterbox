//! Lets the command line tell the app what to show.
use crate::store::Store;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::io::ErrorKind;

pub const FILE: &str = "open.json";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenRequest {
    /// Items to tick on the clean-up page, for a person to review.
    pub select: Vec<String>,
    /// A folder to show in the browser.
    pub browse: Option<String>,
}

pub fn send(store: &Store, request: &OpenRequest) -> Result<()> {
    let _lock = store.exclusive()?;
    store.write(FILE, request)
}

/// Returns the pending request once.
pub fn take(store: &Store) -> Result<Option<OpenRequest>> {
    let _lock = store.exclusive()?;
    let path = store.path(FILE);
    let request = store.read(FILE)?;
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(Some(request)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("Cannot remove {}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_delivered_once() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store {
            folder: temp.path().into(),
        };
        let request = OpenRequest {
            select: vec!["/x".into()],
            browse: None,
        };
        send(&store, &request).unwrap();
        assert_eq!(take(&store).unwrap(), Some(request));
        assert_eq!(take(&store).unwrap(), None);
    }
}
