use serde::Serialize;

const GRID_FIRST_HUNDREDTHS: u8 = 70;
const GRID_LAST_HUNDREDTHS: u8 = 99;
const GRID_STEP: f32 = 0.01;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Distribution {
    pub count: usize,
    pub min: Option<f32>,
    pub p5: Option<f32>,
    pub p25: Option<f32>,
    pub p50: Option<f32>,
    pub p75: Option<f32>,
    pub p95: Option<f32>,
    pub max: Option<f32>,
}

impl Distribution {
    pub fn from_scores(scores: &[f32]) -> Self {
        let mut sorted = scores.to_vec();
        sorted.sort_by(f32::total_cmp);
        Self {
            count: sorted.len(),
            min: sorted.first().copied(),
            p5: nearest_rank_percentile(&sorted, 5),
            p25: nearest_rank_percentile(&sorted, 25),
            p50: nearest_rank_percentile(&sorted, 50),
            p75: nearest_rank_percentile(&sorted, 75),
            p95: nearest_rank_percentile(&sorted, 95),
            max: sorted.last().copied(),
        }
    }
}

pub fn nearest_rank_percentile(sorted: &[f32], percent: usize) -> Option<f32> {
    if sorted.is_empty() {
        return None;
    }
    let rank = (percent * sorted.len()).div_ceil(100).max(1);
    sorted.get(rank.min(sorted.len()) - 1).copied()
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct ThresholdOutcome {
    pub threshold: f32,
    pub positives_caught: usize,
    pub negatives_hinted: usize,
}

impl ThresholdOutcome {
    pub fn evaluate(threshold: f32, positives: &[f32], negatives: &[f32]) -> Self {
        Self {
            threshold,
            positives_caught: count_at_or_above(positives, threshold),
            negatives_hinted: count_at_or_above(negatives, threshold),
        }
    }
}

pub fn count_at_or_above(scores: &[f32], threshold: f32) -> usize {
    scores.iter().filter(|score| **score >= threshold).count()
}

pub fn count_below(scores: &[f32], threshold: f32) -> usize {
    scores.iter().filter(|score| **score < threshold).count()
}

pub fn suggest_threshold(negatives: &[f32]) -> Option<f32> {
    let highest_negative = negatives.iter().copied().max_by(f32::total_cmp)?;
    let grid_choice = (GRID_FIRST_HUNDREDTHS..=GRID_LAST_HUNDREDTHS)
        .map(|hundredths| f32::from(hundredths) / 100.0)
        .find(|threshold| highest_negative < *threshold);
    Some(grid_choice.unwrap_or(highest_negative + GRID_STEP))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distribution_uses_nearest_rank_percentiles() {
        let scores = (1..=20)
            .map(|value| value as f32 / 20.0)
            .collect::<Vec<_>>();
        let distribution = Distribution::from_scores(&scores);
        assert_eq!(distribution.count, 20);
        assert_eq!(distribution.min, Some(0.05));
        assert_eq!(distribution.p5, Some(0.05));
        assert_eq!(distribution.p25, Some(0.25));
        assert_eq!(distribution.p50, Some(0.5));
        assert_eq!(distribution.p95, Some(0.95));
        assert_eq!(distribution.max, Some(1.0));
    }

    #[test]
    fn empty_distribution_has_no_percentiles() {
        let distribution = Distribution::from_scores(&[]);
        assert_eq!(distribution.count, 0);
        assert_eq!(distribution.p50, None);
        assert_eq!(distribution.max, None);
    }

    #[test]
    fn single_score_fills_every_percentile() {
        let distribution = Distribution::from_scores(&[0.4]);
        assert_eq!(distribution.p5, Some(0.4));
        assert_eq!(distribution.p95, Some(0.4));
    }

    #[test]
    fn suggestion_is_smallest_grid_value_above_every_negative() {
        assert_eq!(suggest_threshold(&[0.5, 0.843, 0.7]), Some(0.85));
        assert_eq!(suggest_threshold(&[0.85]), Some(0.86));
        assert_eq!(suggest_threshold(&[0.1]), Some(0.7));
    }

    #[test]
    fn suggestion_above_grid_uses_highest_negative_plus_step() {
        let suggestion = suggest_threshold(&[0.995]).unwrap();
        assert!((suggestion - 1.005).abs() < 1e-6);
    }

    #[test]
    fn suggestion_needs_negatives() {
        assert_eq!(suggest_threshold(&[]), None);
    }

    #[test]
    fn outcome_counts_scores_at_or_above_threshold() {
        let outcome = ThresholdOutcome::evaluate(0.82, &[0.81, 0.82, 0.9], &[0.83, 0.5]);
        assert_eq!(outcome.positives_caught, 2);
        assert_eq!(outcome.negatives_hinted, 1);
        assert_eq!(count_below(&[0.94, 0.95, 0.99], 0.95), 1);
    }
}
