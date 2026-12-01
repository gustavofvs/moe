//! Window-free core of Moe: the chat transcript built from ACP updates, and the
//! orchestrator that reads a finished turn and decides what happens next.

pub mod artifact;
pub mod blast_radius;
pub mod icon;
pub mod migrate;
pub mod orchestrator;
pub mod permrules;
pub mod transcript;
pub mod version;

pub use artifact::{Artifact, ChartKind, ChartSpec, Segment, parse_chart, segments};
pub use icon::{ProjectIcon, discover as discover_icon};
pub use orchestrator::{Decision, Level, Next};
pub use transcript::*;
