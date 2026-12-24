//! The `local_files.sync_status` values.

use rusqlite::types::{Assign, FromSql, FromSqlResult, ToSql, ValueRef};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

macro_rules! sync_statuses {
    ($($(#[$doc:meta])* $variant:ident => $text:literal,)+) => {
        /// Where a tracked path stands relative to the server. Stored, and sent
        /// to the frontend, as the text given by [`SyncStatus::as_str`].
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub enum SyncStatus {
            $($(#[$doc])* $variant,)+
            /// A value this build does not know. The row still loads, matches
            /// none of the known states and keeps its text.
            Unknown(String),
        }

        impl SyncStatus {
            #[cfg(test)]
            const KNOWN: &'static [SyncStatus] = &[$(SyncStatus::$variant,)+];

            pub fn as_str(&self) -> &str {
                match self {
                    $(SyncStatus::$variant => $text,)+
                    SyncStatus::Unknown(other) => other,
                }
            }
        }

        impl From<&str> for SyncStatus {
            fn from(text: &str) -> Self {
                match text {
                    $($text => SyncStatus::$variant,)+
                    other => SyncStatus::Unknown(other.to_string()),
                }
            }
        }
    };
}

sync_statuses! {
    Synced                => "synced",
    /// Queued for upload.
    Pending               => "pending",
    /// Removed locally, the server has not been told yet.
    PendingDelete         => "pending_delete",
    /// Removed on the server, staged behind the bulk-delete guard.
    PendingIncomingDelete => "pending_incoming_delete",
    /// Failed and waiting for its retry time.
    PendingFailed         => "pending_failed",
    Conflict              => "conflict",
    /// Gone from its path, move or delete not yet decided (ADR-0063).
    Disappeared           => "disappeared",
    /// Waiting on a mount giver's quota (ADR-0011).
    BlockedRemoteQuota    => "blocked_remote_quota",
    /// Waiting for another program to close the file (ADR-0077).
    InUse                 => "in_use",
}

impl ToSql for SyncStatus {
    fn to_sql(&self, assign: Assign<'_>) -> rusqlite::Result<()> {
        self.as_str().to_sql(assign)
    }
}

impl FromSql for SyncStatus {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        value.as_str().map(SyncStatus::from)
    }
}

impl Serialize for SyncStatus {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for SyncStatus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(|text| SyncStatus::from(text.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_status_round_trips_through_sql_and_json() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        let unknown = SyncStatus::Unknown("from_the_future".to_string());
        for status in SyncStatus::KNOWN.iter().chain([&unknown]) {
            let (text, back): (String, SyncStatus) = conn
                .query_row("SELECT ?1, ?1", [status], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap();
            assert_eq!(text, status.as_str());
            assert_eq!(&back, status);

            let json = serde_json::to_value(status).unwrap();
            assert_eq!(json, status.as_str());
            assert_eq!(&serde_json::from_value::<SyncStatus>(json).unwrap(), status);
        }
    }

    /// The queries write statuses as SQL literals. A literal that no variant
    /// spells would select nothing, silently.
    #[test]
    fn every_status_literal_in_the_queries_is_a_known_status() {
        let sources = [
            include_str!("chunked_uploads.rs"),
            include_str!("failed_changes.rs"),
            include_str!("files.rs"),
            include_str!("sync_roots.rs"),
        ];
        let mut used = std::collections::BTreeSet::new();
        for source in sources {
            let production = source.split("#[cfg(test)]\nmod tests").next().unwrap();
            for (at, _) in production.match_indices("sync_status") {
                let rest = production[at + "sync_status".len()..].trim_start();
                let list = if let Some(list) = rest.strip_prefix("NOT IN").or_else(|| rest.strip_prefix("IN")) {
                    list.trim_start().strip_prefix('(').and_then(|l| l.split(')').next())
                } else {
                    // `=` and `!=` comparisons and assignments.
                    rest.strip_prefix("!=")
                        .or_else(|| rest.strip_prefix('='))
                        .map(str::trim_start)
                        .filter(|v| v.starts_with('\''))
                        .and_then(|v| v[1..].find('\'').map(|end| &v[..end + 2]))
                };
                let Some(list) = list else { continue };
                used.extend(list.split(',').map(|v| v.trim().trim_matches('\'').to_string()));
            }
        }

        assert!(used.len() > 1, "the scan must find the literals");
        for text in &used {
            assert!(
                !matches!(SyncStatus::from(text.as_str()), SyncStatus::Unknown(_)),
                "unknown status in SQL: {text}"
            );
        }
        // Every known status is selected or written by some statement.
        for status in SyncStatus::KNOWN {
            assert!(used.contains(status.as_str()), "{} is not used in SQL", status.as_str());
        }
    }
}
