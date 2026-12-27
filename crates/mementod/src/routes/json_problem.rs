use axum::extract::rejection::JsonRejection;

const MAX_PATH_CHARS: usize = 120;
const MISSING_FIELD: &str = "missing field `";
const WRONG_VALUE_STARTS: [&str; 7] = [
    "invalid type",
    "invalid value",
    "invalid length",
    "unknown variant",
    "unknown field",
    "duplicate field",
    "data did not match",
];

pub(super) fn describe(rejection: &JsonRejection) -> String {
    let problem = match rejection {
        JsonRejection::JsonDataError(error) => data_problem(&error.body_text()),
        JsonRejection::JsonSyntaxError(_) => Some("the body is not valid JSON".to_owned()),
        JsonRejection::MissingJsonContentType(_) => {
            Some("the content type must be application/json".to_owned())
        }
        _ => None,
    };
    problem.map_or_else(
        || "invalid JSON request".to_owned(),
        |problem| format!("invalid JSON request: {problem}"),
    )
}

fn data_problem(text: &str) -> Option<String> {
    let detail = text
        .split_once("target type: ")
        .map_or(text, |(_, detail)| detail);
    let wrong_value = WRONG_VALUE_STARTS
        .iter()
        .filter_map(|known| detail.find(known))
        .min();
    let missing_field = detail
        .find(MISSING_FIELD)
        .filter(|start| wrong_value.is_none_or(|wrong| *start < wrong));
    let Some(start) = missing_field else {
        return path_before(detail, wrong_value?).map(|path| format!("wrong value for `{path}`"));
    };
    let name = detail[start + MISSING_FIELD.len()..].split('`').next()?;
    Some(match path_before(detail, start) {
        Some(path) => format!("missing field `{name}` in `{path}`"),
        None => format!("missing field `{name}`"),
    })
}

fn path_before(detail: &str, end: usize) -> Option<String> {
    let path = detail[..end].trim_end().strip_suffix(':')?.trim();
    (!path.is_empty() && path != ".").then(|| path.chars().take(MAX_PATH_CHARS).collect())
}
