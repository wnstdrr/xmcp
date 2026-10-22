//! Word filtering for the dashboard (from the old viewer's log search).

/// Every space-separated word of `query` occurs in `line`, ignoring case.
pub fn matches(query: &str, line: &str) -> bool {
    let line = line.to_lowercase();
    query
        .split_whitespace()
        .all(|w| line.contains(w.to_lowercase().as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_match_in_any_order_ignoring_case() {
        assert!(matches("", "anything"));
        assert!(matches("AUTH fix", "xmcp/claude > Fix the auth bug"));
        assert!(matches("  auth   ", "auth"));
        assert!(!matches("auth login", "xmcp/claude > fix auth"));
    }
}
