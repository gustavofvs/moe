//! Window-free core of Moe: the chat transcript built from ACP updates, and the
//! orchestrator that reads a finished turn and decides what happens next.

pub mod artifact;
pub mod orchestrator;
pub mod transcript;

pub use artifact::{Artifact, ChartKind, ChartSpec, Segment, parse_chart, segments};
pub use orchestrator::{Decision, Level, Next};
pub use transcript::*;
