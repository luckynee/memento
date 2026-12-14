use super::{CalibrationReport, Distribution, EarlierKeyReport, ThresholdOutcome};

pub fn render_text(report: &CalibrationReport) -> String {
    let dimensions = report.dimensions.map_or_else(
        || "no stored vectors".to_owned(),
        |value| format!("{value} dimensions"),
    );
    let mut lines = vec![
        format!("model: {} ({dimensions})", report.model),
        format!(
            "project: {}",
            report.project.as_deref().unwrap_or("all projects")
        ),
        "segments by vector model:".to_owned(),
    ];
    lines.extend(
        report
            .segments_by_model
            .iter()
            .map(|(model, count)| format!("  {model}: {count}")),
    );
    lines.push(format!(
        "current-model segments with other dimensions (skipped): {}",
        report.current_model_other_dimension_segments
    ));
    lines.extend(earlier_key_lines(&report.earlier_key));
    let restatements = &report.restatements;
    lines.extend([
        String::new(),
        "restatement duplicates (MEMENTO_DUPLICATE_COSINE_THRESHOLD)".to_owned(),
        format!("  restatement pairs: {}", describe(&restatements.pairs)),
        format!(
            "  random same-kind pairs: {}",
            describe(&restatements.random_pairs)
        ),
        format!(
            "  below configured {:.2}: {} of {} restatement pairs would be stored, not discarded",
            restatements.duplicate_cosine_threshold,
            restatements.pairs_below_threshold,
            restatements.pairs.count
        ),
        String::new(),
        "nothing was changed. To apply a threshold, restart the daemon with MEMENTO_POSSIBLE_PREVIOUS_THRESHOLD=<value> (or MEMENTO_DUPLICATE_COSINE_THRESHOLD=<value>).".to_owned(),
    ]);
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

fn earlier_key_lines(earlier: &EarlierKeyReport) -> Vec<String> {
    let mut lines = vec![
        String::new(),
        "earlier-key hints (MEMENTO_POSSIBLE_PREVIOUS_THRESHOLD)".to_owned(),
        format!("  keyed notes: {}", earlier.keyed_notes),
        format!(
            "  correct hints (previous version, same key): {}",
            describe(&earlier.positives)
        ),
        format!(
            "  wrong hints (best current note of another key): {}",
            describe(&earlier.negatives)
        ),
        outcome_line("configured", &earlier.configured, earlier),
    ];
    lines.push(match &earlier.suggested {
        Some(suggested) => outcome_line("suggested", suggested, earlier),
        None => "  suggested: none (no wrong-hint samples)".to_owned(),
    });
    lines
}

fn outcome_line(label: &str, outcome: &ThresholdOutcome, earlier: &EarlierKeyReport) -> String {
    format!(
        "  {label} {:.2}: catches {} of {} correct, wrongly hints {} of {}",
        outcome.threshold,
        outcome.positives_caught,
        earlier.positives.count,
        outcome.negatives_hinted,
        earlier.negatives.count
    )
}

fn describe(distribution: &Distribution) -> String {
    let values = [
        ("min", distribution.min),
        ("p5", distribution.p5),
        ("p25", distribution.p25),
        ("p50", distribution.p50),
        ("p75", distribution.p75),
        ("p95", distribution.p95),
        ("max", distribution.max),
    ];
    let mut parts = vec![format!("n={}", distribution.count)];
    parts.extend(
        values
            .into_iter()
            .filter_map(|(name, value)| value.map(|value| format!("{name}={value:.3}"))),
    );
    parts.join(" ")
}
