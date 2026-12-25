//! On-demand Sonarr and Radarr library scanning.

/// Row annotation used for files discovered by a library scan.
pub const LIBRARY_SCAN_ANNOTATION: &str = "library_scan";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryQueueOutcome {
    Created,
    Revived,
    Unchanged,
}
