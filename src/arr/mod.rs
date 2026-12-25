//! *arr v3 client contract, tolerant response types, and HTTP transport.

pub mod client;
pub mod types;

pub use client::{ArrClient, HttpArrClient};
pub use types::{
    ApiVersionInfo, ArrError, ArrErrorKind, ArrLanguage, CommandState, CommandStatus, CustomFormat,
    CustomFormatSpec, DeleteOutcome, Episode, EpisodeFile, EpisodeRef, FormatItem, HistoryPage,
    HistoryQuery, HistoryRecord, IdRef, LanguageRef, ManualImportCandidate, ManualImportFile,
    Movie, MovieFile, QualityProfile, QueueItem, QueueStatusMessage, ReleasePush, SearchCommand,
    Series, SystemStatus,
};
