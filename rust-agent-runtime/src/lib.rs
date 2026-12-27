//! A deliberately small, synthetic-only collaboration supervisor.
//! The private catalog and one-shot ledger permit remain in one owning
//! session. Only the fixed bundled fixture can be launched; no real CLI,
//! user executable, shell, external API, credential or arbitrary input.
mod artifact;
mod session;
mod workspace;
pub use session::{Command, RuntimeSession, Scenario};
pub use workspace::{Marker, WorkspaceError, initialize, initialize_dag, initialize_fanout};
