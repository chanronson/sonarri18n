//! *arr v3 client contract, tolerant response types, and HTTP transport.

pub mod client;
pub mod types;

pub use client::{ArrClient, HttpArrClient};
pub use types::{
    ApiVersionInfo, ArrError, ArrErrorKind, ArrLanguage, CommandState, CommandStatus, CustomFormat,
    CustomFormatSpec, DeleteOutcome, Episode, EpisodeFile, EpisodeRef, FormatItem, HistoryPage,
    HistoryQuery, HistoryRecord, LanguageRef, Movie, MovieFile, QualityProfile, QueueItem,
    ReleasePush, SearchCommand, Series, SystemStatus,
};
