use memento_core::protocol::ErrorBody;
use std::fmt::Display;

pub fn describe_daemon_error(status: impl Display, body: &str) -> String {
    match serde_json::from_str::<ErrorBody>(body) {
        Ok(error) => format!("{}: {}", error.error.code, error.error.message),
        Err(_) => format!("HTTP {status}: {}", body.trim()),
    }
}

#[cfg(test)]
mod tests {
    use super::describe_daemon_error;

    #[test]
    fn structured_error_bodies_report_code_and_message() {
        let body = r#"{"error":{"code":"bad_request","message":"query is empty"}}"#;
        assert_eq!(
            describe_daemon_error("400 Bad Request", body),
            "bad_request: query is empty"
        );
    }

    #[test]
    fn unstructured_error_bodies_report_status_and_trimmed_body() {
        assert_eq!(
            describe_daemon_error("500 Internal Server Error", "  upstream exploded\n"),
            "HTTP 500 Internal Server Error: upstream exploded"
        );
    }
}
