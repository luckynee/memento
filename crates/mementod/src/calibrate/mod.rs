mod pairs;
mod read;
mod render;
mod stats;

use std::{collections::BTreeMap, path::Path};

use anyhow::Result;
use serde::Serialize;

use pairs::{CalibrationSegment, ParentLinks};
pub use render::render_text;
pub use stats::{Distribution, ThresholdOutcome};

pub const RANDOM_PAIR_SAMPLE: usize = 2_000;
pub const RANDOM_PAIR_SEED: u64 = 0x6D65_6D65_6E74_6F31;

#[derive(Debug, Clone)]
pub struct CalibrateOptions {
    pub model: String,
    pub project: Option<String>,
    pub possible_previous_threshold: f32,
    pub duplicate_cosine_threshold: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct CalibrationReport {
    pub model: String,
    pub dimensions: Option<usize>,
    pub project: Option<String>,
    pub segments_by_model: BTreeMap<String, u64>,
    pub current_model_other_dimension_segments: u64,
    pub earlier_key: EarlierKeyReport,
    pub restatements: RestatementReport,
    pub changed: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct EarlierKeyReport {
    pub keyed_notes: usize,
    pub positives: Distribution,
    pub negatives: Distribution,
    pub configured: ThresholdOutcome,
    pub suggested: Option<ThresholdOutcome>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RestatementReport {
    pub pairs: Distribution,
    pub random_pairs: Distribution,
    pub duplicate_cosine_threshold: f32,
    pub pairs_below_threshold: usize,
}

pub fn calibrate(path: &Path, options: &CalibrateOptions) -> Result<CalibrationReport> {
    let mut connection = read::open_read_only(path)?;
    let snapshot =
        read::read_snapshot(&mut connection, &options.model, options.project.as_deref())?;
    drop(connection);
    let earlier_key = earlier_key_report(&snapshot.segments, options.possible_previous_threshold);
    let restatements = restatement_report(
        &snapshot.segments,
        &snapshot.parents,
        options.duplicate_cosine_threshold,
    )?;
    Ok(CalibrationReport {
        model: options.model.clone(),
        dimensions: snapshot.dimensions,
        project: options.project.clone(),
        segments_by_model: snapshot.segments_by_model,
        current_model_other_dimension_segments: snapshot.other_dimension_segments,
        earlier_key,
        restatements,
        changed: false,
    })
}

fn earlier_key_report(segments: &[CalibrationSegment], configured: f32) -> EarlierKeyReport {
    let scores = pairs::earlier_key_scores(segments);
    EarlierKeyReport {
        keyed_notes: scores.notes,
        positives: Distribution::from_scores(&scores.positives),
        negatives: Distribution::from_scores(&scores.negatives),
        configured: ThresholdOutcome::evaluate(configured, &scores.positives, &scores.negatives),
        suggested: stats::suggest_threshold(&scores.negatives).map(|threshold| {
            ThresholdOutcome::evaluate(threshold, &scores.positives, &scores.negatives)
        }),
    }
}

fn restatement_report(
    segments: &[CalibrationSegment],
    parents: &ParentLinks,
    duplicate_cosine_threshold: f32,
) -> Result<RestatementReport> {
    let pair_scores = pairs::restatement_pair_scores(segments, parents)?;
    let random_scores = pairs::random_pair_scores(segments, RANDOM_PAIR_SAMPLE, RANDOM_PAIR_SEED)?;
    Ok(RestatementReport {
        pairs: Distribution::from_scores(&pair_scores),
        random_pairs: Distribution::from_scores(&random_scores),
        duplicate_cosine_threshold,
        pairs_below_threshold: stats::count_below(&pair_scores, duplicate_cosine_threshold),
    })
}
